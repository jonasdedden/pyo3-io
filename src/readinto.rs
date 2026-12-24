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
use std::sync::{Arc, Mutex, PoisonError};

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

/// Fills a new `bytes` of `size` bytes, with as many calls of `readinto` as that takes. Retries
/// `Interrupted` and fails with `UnexpectedEof` at EOF.
pub(crate) fn read_exact<'py>(
    obj: &Bound<'py, PyAny>,
    size: usize,
) -> io::Result<Bound<'py, PyBytes>> {
    let buffer = Buffer::new(obj.py(), size)?;
    buffer.fill(obj, size, true)?;
    buffer.check_released()?;
    buffer.bytes()
}

/// Calls `readinto` once, for at most `size` bytes. Returns a `bytes` that starts with what was read,
/// and how much that is.
pub(crate) fn read_once<'py>(
    obj: &Bound<'py, PyAny>,
    size: usize,
    spare: &SpareBuffer,
) -> io::Result<(Bound<'py, PyBytes>, usize)> {
    let py = obj.py();
    let buffer = match spare.take(py, size) {
        Some(buffer) => buffer,
        None => Buffer::new(py, size)?,
    };
    let result = buffer.fill(obj, size, false);
    let released = buffer.check_released();
    let len = match result {
        Ok(len) => len,
        Err(err) => {
            if err.kind() == io::ErrorKind::WouldBlock && released.is_ok() {
                spare.put(buffer);
            }
            return Err(err);
        }
    };
    released?;
    let bytes = buffer.bytes()?;
    // A full buffer goes to the caller. At the end of the file, there is likely no next read.
    if (1..buffer.size).contains(&len) {
        spare.put(buffer);
    }
    Ok((bytes, len))
}

/// A `BytesIO` of `size` bytes for `readinto` to fill.
struct Buffer<'py> {
    bytes_io: Bound<'py, PyAny>,
    size: usize,
}

impl<'py> Buffer<'py> {
    fn new(py: Python<'py>, size: usize) -> PyResult<Self> {
        static BYTES_IO: PyOnceLock<Py<PyType>> = PyOnceLock::new();
        // Passed on without keeping a reference: `BytesIO` copies a `bytes` that is shared before
        // exposing it as writable. Zero-filled, so a `readinto` that reports bytes it did not
        // write exposes no uninitialised memory.
        let zeros = PyBytes::new_with(py, size, |_| Ok(()))?;
        let bytes_io = BYTES_IO.import(py, "io", "BytesIO")?.call1((zeros,))?;
        Ok(Self { bytes_io, size })
    }

    /// Reads into the first `size` bytes. See [`fill`].
    fn fill(&self, obj: &Bound<'py, PyAny>, size: usize, exact: bool) -> io::Result<usize> {
        let py = obj.py();
        let whole = self.bytes_io.call_method0(intern!(py, "getbuffer"))?;
        let view = if size == self.size {
            whole.clone()
        } else {
            whole.get_item(PySlice::new(py, 0, size as isize, 1))?
        };
        let filled = fill(obj, &view, size, exact);
        for view in [view, whole] {
            // Fails only if something still exports it, which `check_released` notices too.
            let _ = view.call_method0(intern!(py, "release"));
        }
        filled
    }

    /// Fails if `readinto` kept a view.
    fn check_released(&self) -> io::Result<()> {
        let py = self.bytes_io.py();
        // Keeps the size, but fails while a view exists.
        let result = self
            .bytes_io
            .call_method1(intern!(py, "truncate"), (self.size,));
        match result {
            Ok(_) => Ok(()),
            Err(err) if err.is_instance_of::<PyBufferError>(py) => {
                Err(Error::RetainedBuffer.into())
            }
            Err(err) => Err(err.into()),
        }
    }

    /// All of the buffer, without copying it. Once this is shared, `BytesIO` copies it before it
    /// exposes it as writable again. Fails if something else got hold of the `BytesIO` and resized
    /// it.
    fn bytes(&self) -> io::Result<Bound<'py, PyBytes>> {
        let bytes = self
            .bytes_io
            .call_method0(intern!(self.bytes_io.py(), "getvalue"))?;
        let bytes: Bound<'py, PyBytes> = bytes.cast_into().map_err(PyErr::from)?;
        if bytes.as_bytes().len() != self.size {
            return Err(Error::RetainedBuffer.into());
        }
        Ok(bytes)
    }
}

/// The buffer of a read that did not fill it, for the next one.
///
/// Zeroing a new one costs as much as a full read: some 200 µs for 5 MiB, for every 1.4 KB that a
/// socket returns, or every time a non-blocking object has nothing yet. `RawIOBase.read` does not
/// zero its buffer, but takes several times as long if much arrives, as it copies that.
///
/// Holds on to the memory between reads: at most one buffer per file, of at most [`MAX_SPARE`]. A
/// `readinto` that reports more than it wrote gets what it wrote there before.
///
/// Shared by a wrapper, its clones and its bound forms. `None` for objects that `readinto` is never
/// used for.
#[derive(Clone)]
pub(crate) struct SpareBuffer(Option<Arc<Mutex<Option<UnboundBuffer>>>>);

/// The largest buffer to keep. There may never be a next read, and a file can stay open for long.
const MAX_SPARE: usize = 16 * 1024 * 1024;

/// The `BytesIO` and the size of a [`Buffer`].
type UnboundBuffer = (Py<PyAny>, usize);

impl SpareBuffer {
    pub(crate) fn new(min_readinto: usize) -> Self {
        Self((min_readinto != usize::MAX).then(Arc::default))
    }

    /// Takes the buffer out, so that threads that share the file never use the same one. Drops it if
    /// it does not suit `size`. It may be larger, as filling a buffer read by read asks for less each
    /// time.
    fn take<'py>(&self, py: Python<'py>, size: usize) -> Option<Buffer<'py>> {
        let (bytes_io, capacity) = self.replace(None)?;
        (size..=size.saturating_mul(2))
            .contains(&capacity)
            .then(|| Buffer {
                bytes_io: bytes_io.into_bound(py),
                size: capacity,
            })
    }

    fn put(&self, buffer: Buffer<'_>) {
        if buffer.size <= MAX_SPARE {
            self.replace(Some((buffer.bytes_io.unbind(), buffer.size)));
        }
    }

    /// Runs no Python code while it holds the lock.
    fn replace(&self, new: Option<UnboundBuffer>) -> Option<UnboundBuffer> {
        let mut spare = self
            .0
            .as_ref()?
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *spare, new)
    }
}

/// Calls `readinto` on `view`, which has `size` bytes: once, or until it is full if `exact` (retrying
/// `Interrupted`, failing with `UnexpectedEof` at EOF). Returns how much of it was filled.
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
