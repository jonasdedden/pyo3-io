//! Reading through `readinto` for objects whose `read` is inherited from `io.RawIOBase` or
//! `io.BufferedIOBase`. `RawIOBase.read(n)` zero-fills a `bytearray(n)`, calls `readinto` and
//! copies the result into a new `bytes`; calling `readinto` on a fresh `bytes` skips the second
//! allocation and the copy.
//!
//! `readinto` gets a writable `memoryview` of a new `bytes` through [`ReadIntoTarget`], which
//! counts the views it has handed out. The `bytes` is only handed back once none remain, so it
//! cannot change after the caller gets it. Rust memory is never exposed to Python: a view the
//! callee kept would outlive it.

use crate::{binary::check_size, Error};
use pyo3::exceptions::PyBufferError;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBytes, PyMemoryView, PySlice};
use pyo3::{ffi, intern};
use std::io;
use std::os::raw::c_int;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

/// The smallest request worth reading through `readinto` when `read` is `RawIOBase.read`. The
/// exporter, `memoryview` and `release()` cost about 80 ns a call; `RawIOBase.read`'s extra
/// allocation and copy cost as much near 4 KiB.
const MIN_RAW_READINTO: usize = 8 * 1024;

/// The smallest request to read through `readinto` rather than `read`; `usize::MAX` for never.
///
/// `io.RawIOBase.read` delegates to `readinto`, so `readinto` is used from
/// [`MIN_RAW_READINTO`]. `io.BufferedIOBase.read` raises, so `readinto` is always used.
pub(crate) fn readinto_threshold(obj: &Bound<'_, PyAny>) -> PyResult<usize> {
    static INHERITED_READS: PyOnceLock<[Py<PyAny>; 2]> = PyOnceLock::new();
    let py = obj.py();
    let name = intern!(py, "read");
    let [raw, buffered] = INHERITED_READS.get_or_try_init(py, || {
        let io = py.import("io")?;
        let read = |class| PyResult::Ok(io.getattr(class)?.getattr(name)?.unbind());
        PyResult::Ok([read("RawIOBase")?, read("BufferedIOBase")?])
    })?;
    let Ok(read) = obj.get_type().getattr(name) else {
        return Ok(usize::MAX);
    };
    let threshold = if read.is(raw) {
        MIN_RAW_READINTO
    } else if read.is(buffered) {
        0
    } else {
        return Ok(usize::MAX);
    };
    // A `read` set on the instance wins over the inherited one.
    let inherited = read.call_method1(intern!(py, "__get__"), (obj,))?;
    Ok(if obj.getattr(name)?.eq(inherited)? {
        threshold
    } else {
        usize::MAX
    })
}

/// Calls `readinto` on a new `bytes` of `size` bytes: once, or until it is full if `exact`
/// (retrying `Interrupted`, failing with `UnexpectedEof` at EOF). Returns the `bytes` and how
/// much of it was filled.
pub(crate) fn read_into_new<'py>(
    obj: &Bound<'py, PyAny>,
    size: usize,
    exact: bool,
) -> io::Result<(Bound<'py, PyBytes>, usize)> {
    let py = obj.py();
    // Zero-filled, so a `readinto` that reports bytes it did not write exposes no
    // uninitialised memory.
    let bytes = PyBytes::new_with(py, size, |_| Ok(()))?;
    let target = Bound::new(
        py,
        ReadIntoTarget {
            bytes: bytes.clone().unbind(),
            exports: AtomicUsize::new(0),
        },
    )?;
    let view = PyMemoryView::from(target.as_any())?;
    let filled = fill(obj, &view, size, exact);
    // Fails only if something still exports `view`; the count check below catches that too.
    let _ = view.call_method0(intern!(py, "release"));
    drop(view);
    let filled = filled?;
    // From here on the exporter refuses new views.
    let exports = &target.get().exports;
    if exports.compare_exchange(0, CLOSED, SeqCst, SeqCst).is_err() {
        return Err(Error::RetainedBuffer.into());
    }
    Ok((bytes, filled))
}

fn fill(
    obj: &Bound<'_, PyAny>,
    view: &Bound<'_, PyMemoryView>,
    size: usize,
    exact: bool,
) -> io::Result<usize> {
    let py = obj.py();
    let mut filled = 0;
    loop {
        let rest = if filled == 0 {
            view.clone().into_any()
        } else {
            view.get_item(PySlice::new(py, filled as isize, size as isize, 1))?
        };
        let result = obj.call_method1(intern!(py, "readinto"), (rest,));
        let got = match result.map_err(io::Error::from) {
            Err(err) if exact && err.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if got.is_none() {
            return Err(Error::would_block_read().into());
        }
        let got = got.extract::<usize>()?;
        check_size(got, size - filled)?;
        filled += got;
        if !exact || filled == size {
            return Ok(filled);
        }
        if got == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
}

/// The value of [`ReadIntoTarget::exports`] once the `bytes` has been handed out.
const CLOSED: usize = usize::MAX;

/// Exports a writable buffer over a `bytes` that nothing else has seen yet.
#[pyclass(frozen, module = "pyo3_io", name = "_ReadIntoTarget")]
struct ReadIntoTarget {
    bytes: Py<PyBytes>,
    /// Views handed out and not yet released, or [`CLOSED`].
    exports: AtomicUsize,
}

#[pymethods]
impl ReadIntoTarget {
    unsafe fn __getbuffer__(
        slf: Bound<'_, Self>,
        view: *mut ffi::Py_buffer,
        flags: c_int,
    ) -> PyResult<()> {
        let Self { bytes, exports } = slf.get();
        // Overflows, and so fails, only for `CLOSED`.
        #[allow(deprecated)] // Its new name, `try_update`, is newer than the MSRV.
        let exported = exports.fetch_update(SeqCst, SeqCst, |count| count.checked_add(1));
        if exported.is_err() {
            // SAFETY: `view` is the buffer CPython asked us to fill; on failure `obj` must be NULL.
            unsafe { (*view).obj = std::ptr::null_mut() };
            return Err(PyBufferError::new_err(
                "the readinto() buffer was already returned",
            ));
        }
        let len = bytes.as_bytes(slf.py()).len();
        // SAFETY: the `bytes` was created by `read_into_new` and only reaches Python through this
        // exporter, so writing to it is unobservable until `read_into_new` hands it out, which
        // happens only after every view has been released and `exports` is `CLOSED`. `bytes` keeps
        // it alive while exported, and `PyBuffer_FillInfo` stores a new reference to `slf` in
        // `view.obj` (or NULL on failure).
        let filled = unsafe {
            let data = ffi::PyBytes_AsString(bytes.as_ptr());
            ffi::PyBuffer_FillInfo(
                view,
                slf.as_ptr(),
                data.cast(),
                len as ffi::Py_ssize_t,
                0,
                flags,
            )
        };
        if filled == -1 {
            exports.fetch_sub(1, SeqCst);
            return Err(PyErr::fetch(slf.py()));
        }
        Ok(())
    }

    unsafe fn __releasebuffer__(&self, _view: *mut ffi::Py_buffer) {
        self.exports.fetch_sub(1, SeqCst);
    }
}
