//! Reading through `readinto` for objects whose `read` is inherited from `io.RawIOBase` or
//! `io.BufferedIOBase`. `RawIOBase.read(n)` zero-fills a `bytearray(n)`, calls `readinto` and
//! copies the result into a new `bytes`; calling `readinto` on a fresh `bytes` skips the second
//! allocation and the copy.
//!
//! `readinto` gets a writable `memoryview` of a new `bytes` through [`ReadIntoTarget`], which
//! counts the views it has handed out. The `bytes` is only handed back once none remain, so it
//! cannot change after the caller gets it. Rust memory is never exposed to Python: a view the
//! callee kept would outlive it.

use crate::Error;
use pyo3::exceptions::PyBufferError;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBytes, PyMemoryView, PySlice};
use pyo3::{ffi, intern};
use std::io;
use std::os::raw::c_int;
use std::sync::{Mutex, MutexGuard, PoisonError};

static RAW_READ: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static BUFFERED_READ: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

fn inherited_read<'py>(
    py: Python<'py>,
    cell: &'static PyOnceLock<Py<PyAny>>,
    class: &str,
) -> PyResult<&'py Bound<'py, PyAny>> {
    cell.get_or_try_init(py, || {
        Ok(py
            .import("io")?
            .getattr(class)?
            .getattr(intern!(py, "read"))?
            .unbind())
    })
    .map(|read| read.bind(py))
}

/// The smallest request worth reading through `readinto` when `read` is `RawIOBase.read`. The
/// exporter, `memoryview` and `release()` cost about 80 ns a call; `RawIOBase.read`'s extra
/// allocation and copy cost as much near 4 KiB.
const MIN_RAW_READINTO: usize = 8 * 1024;

/// The smallest request to read through `readinto` rather than `read`; `usize::MAX` for never.
///
/// `io.RawIOBase.read` delegates to `readinto`, so `readinto` is used from
/// [`MIN_RAW_READINTO`]. `io.BufferedIOBase.read` raises, so `readinto` is always used.
pub(crate) fn readinto_threshold(obj: &Bound<'_, PyAny>) -> PyResult<usize> {
    let py = obj.py();
    let Ok(read) = obj.get_type().getattr(intern!(py, "read")) else {
        return Ok(usize::MAX);
    };
    Ok(if read.is(inherited_read(py, &RAW_READ, "RawIOBase")?) {
        MIN_RAW_READINTO
    } else if read.is(inherited_read(py, &BUFFERED_READ, "BufferedIOBase")?) {
        0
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
            state: Mutex::new(State {
                bytes: Some(bytes.clone().unbind()),
                exports: 0,
            }),
        },
    )?;
    let view = PyMemoryView::from(target.as_any())?;
    let filled = fill(obj, &view, size, exact);
    // Fails only if something still exports `view`; the count check below catches that too.
    let _ = view.call_method0(intern!(py, "release"));
    drop(view);
    let filled = filled?;
    if target.get().take().is_none() {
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
        let got = match obj.call_method1(intern!(py, "readinto"), (rest,)) {
            Ok(got) if got.is_none() => return Err(Error::would_block_read().into()),
            Ok(got) => got.extract::<usize>()?,
            Err(err) => {
                let err = io::Error::from(err);
                if exact && err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
        };
        if got > size - filled {
            return Err(Error::OverlongRead {
                got,
                asked: size - filled,
            }
            .into());
        }
        filled += got;
        if !exact || filled == size {
            return Ok(filled);
        }
        if got == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
}

struct State {
    /// `None` once taken back; no new views are handed out after that.
    bytes: Option<Py<PyBytes>>,
    /// Views handed out and not yet released.
    exports: usize,
}

/// Exports a writable buffer over a `bytes` that nothing else has seen yet.
#[pyclass(frozen, module = "pyo3_io", name = "_ReadIntoTarget")]
struct ReadIntoTarget {
    state: Mutex<State>,
}

impl ReadIntoTarget {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The `bytes`, if no view of it remains; it is no longer exported afterwards either way.
    fn take(&self) -> Option<Py<PyBytes>> {
        let mut state = self.lock();
        if state.exports == 0 {
            state.bytes.take()
        } else {
            None
        }
    }
}

#[pymethods]
impl ReadIntoTarget {
    unsafe fn __getbuffer__(
        slf: Bound<'_, Self>,
        view: *mut ffi::Py_buffer,
        flags: c_int,
    ) -> PyResult<()> {
        let mut state = slf.get().lock();
        let Some(bytes) = &state.bytes else {
            // SAFETY: `view` is the buffer CPython asked us to fill; on failure `obj` must be NULL.
            unsafe { (*view).obj = std::ptr::null_mut() };
            return Err(PyBufferError::new_err(
                "the readinto() buffer was already returned",
            ));
        };
        let bytes = bytes.bind(slf.py());
        let len = bytes.as_bytes().len();
        // SAFETY: the `bytes` was created by `read_into_new` and only reaches Python through this
        // exporter, so writing to it is unobservable until `take` hands it back, which happens
        // only after every view has been released. `State::bytes` keeps it alive while exported,
        // and `PyBuffer_FillInfo` stores a new reference to `slf` in `view.obj` (or NULL on
        // failure).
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
            return Err(PyErr::fetch(slf.py()));
        }
        state.exports += 1;
        Ok(())
    }

    unsafe fn __releasebuffer__(&self, _view: *mut ffi::Py_buffer) {
        self.lock().exports -= 1;
    }
}
