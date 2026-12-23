//! Reading through `readinto` for objects whose `read` is inherited from `io.RawIOBase` or
//! `io.BufferedIOBase`. `RawIOBase.read(n)` calls `readinto` on a `bytearray(n)` and copies
//! the result into a new `bytes`; calling `readinto` on a fresh `bytes` skips the second allocation
//! and the copy.
//!
//! Python 3.15 no longer makes that copy, but its `read` still hands over a `bytearray`. Assigning to
//! a slice of one, as in `b[:n] = data`, first copies `data`, which a `memoryview` does not. Large
//! reads of an object that does so can take several times as long through `read`.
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
/// `BytesIO` and its view cost about 0.2 µs a call; `RawIOBase.read`'s extra allocation and copy
/// cost as much between 8 and 16 KiB.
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

/// Calls `readinto` on a new buffer of `size` bytes: once, or until it is full if `exact`
/// (retrying `Interrupted`, failing with `UnexpectedEof` at EOF). Returns the buffer and how much of
/// it was filled.
pub(crate) fn read_into_new<'py>(
    obj: &Bound<'py, PyAny>,
    size: usize,
    exact: bool,
) -> io::Result<(Bound<'py, PyBytes>, usize)> {
    static BYTES_IO: PyOnceLock<Py<PyType>> = PyOnceLock::new();
    let py = obj.py();
    // Passed on without keeping a reference: `BytesIO` copies a `bytes` that is shared before
    // exposing it as writable. Zero-filled, so a `readinto` that reports bytes it did not write
    // exposes no uninitialised memory.
    let zeros = PyBytes::new_with(py, size, |_| Ok(()))?;
    let buffer = BYTES_IO.import(py, "io", "BytesIO")?.call1((zeros,))?;
    let view = buffer.call_method0(intern!(py, "getbuffer"))?;
    let filled = fill(obj, &view, size, exact);
    // Fails only if something still exports `view`; `truncate` below notices that too.
    let _ = view.call_method0(intern!(py, "release"));
    let filled = filled?;
    // Keeps the size, but fails while a view exists. Shrinking to `filled` would give the memory back
    // to the system, and the next read would pay for that in page faults.
    if let Err(err) = buffer.call_method1(intern!(py, "truncate"), (size,)) {
        return Err(if err.is_instance_of::<PyBufferError>(py) {
            Error::RetainedBuffer.into()
        } else {
            err.into()
        });
    }
    let bytes = buffer.call_method0(intern!(py, "getvalue"))?;
    Ok((bytes.cast_into().map_err(PyErr::from)?, filled))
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
