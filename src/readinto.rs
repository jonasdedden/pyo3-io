//! Reading through `readinto` for objects whose `read` is inherited from `io.RawIOBase` or
//! `io.BufferedIOBase`. `RawIOBase.read(n)` zero-fills a `bytearray(n)`, calls `readinto` and
//! copies the result into a new `bytes`; calling `readinto` on a fresh `bytes` skips the second
//! allocation and the copy. From Python 3.15 on, `RawIOBase.read` needs neither.
//!
//! `readinto` gets the writable `memoryview` of an `io.BytesIO`, whose `getvalue()` then returns
//! the `bytes` underneath without copying it. `BytesIO` refuses to be resized while a view of it
//! exists, and copies rather than let a view change a `bytes` it has returned. Rust memory is never
//! exposed to Python: a view the callee kept would outlive it.

use crate::{binary::check_size, Error};
use pyo3::exceptions::PyBufferError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBytes, PySlice, PyType};
use std::io;

/// The smallest request worth reading through `readinto` when `read` is `RawIOBase.read`. The
/// `BytesIO` and its view cost about 0.3 µs a call; `RawIOBase.read`'s extra allocation and copy
/// cost as much near 32 KiB.
const MIN_RAW_READINTO: usize = 32 * 1024;

/// The smallest requests to read through `readinto` rather than `read`; `usize::MAX` for never.
#[derive(Clone, Copy)]
pub(crate) struct MinReadinto {
    /// For a single call.
    pub(crate) once: usize,
    /// For filling the whole request, however many calls that takes.
    pub(crate) exact: usize,
}

impl MinReadinto {
    pub(crate) const NEVER: Self = Self::from(usize::MAX);

    const fn from(size: usize) -> Self {
        Self {
            once: size,
            exact: size,
        }
    }
}

/// Which reads of `obj` go through `readinto`.
///
/// `io.RawIOBase.read` delegates to `readinto`, so `readinto` is used from
/// [`MIN_RAW_READINTO`]. From Python 3.15 on that `read` is faster for a single call, but not for
/// several short ones, whose results have to be joined. `io.BufferedIOBase.read` raises, so
/// `readinto` is always used.
pub(crate) fn min_readinto(obj: &Bound<'_, PyAny>) -> PyResult<MinReadinto> {
    static INHERITED_READS: PyOnceLock<[Py<PyAny>; 2]> = PyOnceLock::new();
    static RAW: PyOnceLock<MinReadinto> = PyOnceLock::new();
    let py = obj.py();
    let name = intern!(py, "read");
    let [raw, buffered] = INHERITED_READS.get_or_try_init(py, || {
        let io = py.import("io")?;
        let read = |class| PyResult::Ok(io.getattr(class)?.getattr(name)?.unbind());
        PyResult::Ok([read("RawIOBase")?, read("BufferedIOBase")?])
    })?;
    let Ok(read) = obj.get_type().getattr(name) else {
        return Ok(MinReadinto::NEVER);
    };
    let min = if read.is(raw) {
        *RAW.get_or_init(py, || {
            let mut min = MinReadinto::from(MIN_RAW_READINTO);
            if py.version_info() >= (3, 15) {
                min.once = usize::MAX;
            }
            min
        })
    } else if read.is(buffered) {
        MinReadinto::from(0)
    } else {
        return Ok(MinReadinto::NEVER);
    };
    // A `read` set on the instance wins over the inherited one.
    let inherited = read.call_method1(intern!(py, "__get__"), (obj,))?;
    Ok(if obj.getattr(name)?.eq(inherited)? {
        min
    } else {
        MinReadinto::NEVER
    })
}

/// Calls `readinto` on a new buffer of `size` bytes: once, or until it is full if `exact`
/// (retrying `Interrupted`, failing with `UnexpectedEof` at EOF). Returns the part it filled.
pub(crate) fn read_into_new<'py>(
    obj: &Bound<'py, PyAny>,
    size: usize,
    exact: bool,
) -> io::Result<Bound<'py, PyBytes>> {
    static BYTES_IO: PyOnceLock<Py<PyType>> = PyOnceLock::new();
    let py = obj.py();
    // Passed on without keeping a reference: `BytesIO` copies a `bytes` that is shared before
    // exposing it as writable. Zero-filled, so a `readinto` that reports bytes it did not write
    // exposes no uninitialised memory.
    let zeros = PyBytes::new_with(py, size, |_| Ok(()))?;
    let buffer = BYTES_IO.import(py, "io", "BytesIO")?.call1((zeros,))?;
    let view = buffer.call_method0(intern!(py, "getbuffer"))?;
    let filled = fill(obj, &view, size, exact);
    // Fails only if something still exports `view`; `truncate` below catches that too.
    let _ = view.call_method0(intern!(py, "release"));
    let filled = filled?;
    if let Err(err) = buffer.call_method1(intern!(py, "truncate"), (filled,)) {
        return Err(if err.is_instance_of::<PyBufferError>(py) {
            Error::RetainedBuffer.into()
        } else {
            err.into()
        });
    }
    let bytes = buffer.call_method0(intern!(py, "getvalue"))?;
    Ok(bytes.cast_into().map_err(PyErr::from)?)
}

fn fill(
    obj: &Bound<'_, PyAny>,
    view: &Bound<'_, PyAny>,
    size: usize,
    exact: bool,
) -> io::Result<usize> {
    let py = obj.py();
    let mut filled = 0;
    loop {
        let rest = if filled == 0 {
            view.clone()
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
