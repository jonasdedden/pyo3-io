//! [`std::io`] implementations for binary files, which pass bytes through undecoded.

use crate::{readinto, BinaryPayload, BoundPyBinaryIO, Error, PyBinaryIO};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyMemoryView};
use std::io::{self, Read, Seek, SeekFrom, Write};

impl<'py, const WRITE: bool, const SEEK: bool, const FILENO: bool>
    BoundPyBinaryIO<'py, true, WRITE, SEEK, FILENO>
{
    /// Reads up to `size` bytes with one Python call and returns them. A short read is
    /// valid; for a positive `size`, empty bytes indicate EOF.
    ///
    /// Usually this is `read(size)`, and the original `bytes` object is returned without
    /// copying, or an immutable snapshot of any other readable buffer. If the object's `read`
    /// is inherited from `io.RawIOBase` or `io.BufferedIOBase`, which delegate to `readinto`,
    /// `readinto` is called on a new `bytes` instead, saving the copy `RawIOBase.read` makes.
    /// For `RawIOBase` that happens from 8 KiB, below which `readinto`'s per-call overhead
    /// outweighs the copy. Which `read` the object inherits is checked once, when the wrapper
    /// is created.
    /// The result can outlive the reader.
    ///
    /// `None` maps to [`io::ErrorKind::WouldBlock`], non-buffers and oversized results to
    /// [`io::ErrorKind::InvalidData`], as does a `readinto` that keeps a reference to its
    /// buffer. Python exceptions propagate as I/O errors, and an `InterruptedError` is
    /// returned as [`io::ErrorKind::Interrupted`] rather than retried.
    ///
    /// To get exactly `size` bytes, use [`read_bytes_exact`](Self::read_bytes_exact). A
    /// detached reader can use these methods through [`bind`](crate::PyIO::bind).
    pub fn read_bytes(&self, size: usize) -> io::Result<Bound<'py, PyBytes>> {
        let (bytes, len) = self.read_chunk(size)?;
        if len == bytes.as_bytes().len() {
            return Ok(bytes);
        }
        Ok(PyBytes::new(bytes.py(), &bytes.as_bytes()[..len]))
    }

    /// Returns exactly `size` bytes, reading until they have arrived and retrying
    /// [`io::ErrorKind::Interrupted`], as [`Read::read_exact`] does.
    ///
    /// Through `read`, a full first result is returned without copying; otherwise the pieces
    /// are joined into one new `bytes`. Through `readinto` (see [`read_bytes`](Self::read_bytes)),
    /// every call fills the remainder of the same new `bytes`. EOF before `size` bytes fails
    /// with [`io::ErrorKind::UnexpectedEof`]; what was read before an error is lost.
    pub fn read_bytes_exact(&self, size: usize) -> io::Result<Bound<'py, PyBytes>> {
        let obj = self.as_py_object();
        if size > 0 && self.reads_into(size) {
            return Ok(readinto::read_into_new(obj, size, true)?.0);
        }
        let mut chunks = Vec::new();
        let mut got = 0;
        while got < size {
            let chunk = match self.read_bytes(size - got) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            match chunk.as_bytes().len() {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                len if len == size => return Ok(chunk),
                len => got += len,
            }
            chunks.push(chunk);
        }
        Ok(PyBytes::new_with(obj.py(), size, |out| {
            let mut rest = out;
            for chunk in &chunks {
                let (head, tail) = rest.split_at_mut(chunk.as_bytes().len());
                head.copy_from_slice(chunk.as_bytes());
                rest = tail;
            }
            Ok(())
        })?)
    }

    /// Whether to read `size` bytes through `readinto` rather than `read`.
    #[inline]
    fn reads_into(&self, size: usize) -> bool {
        size >= self.min_readinto
    }

    /// One read of at most `size` bytes: a `bytes` whose first `len` bytes are the data.
    #[inline]
    fn read_chunk(&self, size: usize) -> io::Result<(Bound<'py, PyBytes>, usize)> {
        let obj = self.as_py_object();
        if self.reads_into(size) {
            return readinto::read_into_new(obj, size, false);
        }
        let result = obj.call_method1(intern!(obj.py(), "read"), (size,))?;
        let bytes = match result.cast_into::<PyBytes>() {
            Ok(bytes) => {
                check_size(bytes.as_bytes().len(), size)?;
                bytes
            }
            Err(err) => snapshot(err.into_inner(), size)?,
        };
        let len = bytes.as_bytes().len();
        Ok((bytes, len))
    }

    fn read_with(&self, size: usize, consume: impl FnOnce(&[u8])) -> io::Result<usize> {
        let (chunk, len) = self.read_chunk(size)?;
        consume(&chunk.as_bytes()[..len]);
        Ok(len)
    }
}

fn check_size(got: usize, asked: usize) -> io::Result<()> {
    if got > asked {
        return Err(Error::OverlongRead { got, asked }.into());
    }
    Ok(())
}

fn snapshot(result: Bound<'_, PyAny>, size: usize) -> io::Result<Bound<'_, PyBytes>> {
    if result.is_none() {
        return Err(Error::would_block_read().into());
    }
    let py = result.py();
    let view = result
        .cast_into::<PyMemoryView>()
        .or_else(|err| PyMemoryView::from(&err.into_inner()))
        .map_err(Error::wrong_payload::<BinaryPayload>)?;
    // Reject oversized buffers before allocating a copy. len(view) counts elements, not bytes.
    let nbytes = view
        .getattr(intern!(py, "nbytes"))
        .and_then(|n| n.extract::<usize>())
        .map_err(Error::wrong_payload::<BinaryPayload>)?;
    check_size(nbytes, size)?;
    // The buffer may be mutable or strided.
    Ok(view
        .call_method0(intern!(py, "tobytes"))
        .and_then(|bytes| bytes.cast_into::<PyBytes>().map_err(Into::into))
        .map_err(Error::wrong_payload::<BinaryPayload>)?)
}

/// The first read size of [`read_to_end`](Read::read_to_end), as std's default buffer.
const FIRST_BULK_READ: usize = 8 * 1024;
/// Bulk reads grow no further than this, keeping each `bytes` Python allocates below glibc's
/// 128 KiB mmap threshold. Growing unbounded made a 16 MiB `read_to_end` 2-4x slower.
const MAX_BULK_READ: usize = 64 * 1024;

impl<const WRITE: bool, const SEEK: bool, const FILENO: bool> Read
    for BoundPyBinaryIO<'_, true, WRITE, SEEK, FILENO>
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.read_with(buf.len(), |bytes| buf[..bytes.len()].copy_from_slice(bytes))
    }

    /// Std's contract, but appending each `bytes` Python returns rather than zero-filling spare
    /// capacity to read into.
    fn read_to_end(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        let start = out.len();
        // Start from the capacity the caller reserved and double while reads fill up, as std does.
        let mut size = (out.capacity() - start).clamp(FIRST_BULK_READ, MAX_BULK_READ);
        loop {
            match self.read_with(size, |bytes| out.extend_from_slice(bytes)) {
                Ok(0) => return Ok(out.len() - start),
                Ok(got) if got == size => size = (size * 2).min(MAX_BULK_READ),
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
    }

    /// Std's contract: nothing is appended unless all of it is UTF-8, and I/O errors win.
    fn read_to_string(&mut self, out: &mut String) -> io::Result<usize> {
        // Only an empty `out` can lend its buffer, as the new bytes are validated before appending.
        let mut bytes = if out.is_empty() {
            std::mem::take(out).into_bytes()
        } else {
            Vec::new()
        };
        let result = self.read_to_end(&mut bytes);
        match String::from_utf8(bytes) {
            Ok(text) => {
                if out.is_empty() {
                    *out = text;
                } else {
                    out.push_str(&text);
                }
                result
            }
            Err(invalid) => result.and_then(|_| {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    invalid.utf8_error(),
                ))
            }),
        }
    }
}

impl<const READ: bool, const SEEK: bool, const FILENO: bool> Write
    for BoundPyBinaryIO<'_, READ, true, SEEK, FILENO>
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let obj = self.as_py_object();
        let py = obj.py();
        crate::write::write_result(
            py,
            obj.call_method1(intern!(py, "write"), (PyBytes::new(py, buf),)),
            buf.len(),
            "bytes",
        )
    }

    /// Flushes the object, or does nothing if it has no `flush`.
    fn flush(&mut self) -> io::Result<()> {
        crate::write::flush(self.as_py_object())
    }
}

impl<const READ: bool, const WRITE: bool, const FILENO: bool> Seek
    for BoundPyBinaryIO<'_, READ, WRITE, true, FILENO>
{
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let (offset, whence) = match pos {
            SeekFrom::Start(offset) => (
                i64::try_from(offset).map_err(|_| Error::OutOfRange {
                    what: "seek offset",
                })?,
                0,
            ),
            SeekFrom::Current(offset) => (offset, 1),
            SeekFrom::End(offset) => (offset, 2),
        };
        let obj = self.as_py_object();
        let py = obj.py();
        Ok(obj
            .call_method1(intern!(py, "seek"), (offset, whence))?
            .extract()?)
    }
}

// ---------------------------------------------------------------- detached forms
//
// Attach once and delegate. The looping provided methods are overridden too, so the whole loop
// runs under one attach.

impl<const WRITE: bool, const SEEK: bool, const FILENO: bool> Read
    for PyBinaryIO<true, WRITE, SEEK, FILENO>
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Python::attach(|py| self.bind(py).read(buf))
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        Python::attach(|py| self.bind(py).read_exact(buf))
    }

    fn read_to_end(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        Python::attach(|py| self.bind(py).read_to_end(out))
    }

    fn read_to_string(&mut self, out: &mut String) -> io::Result<usize> {
        Python::attach(|py| self.bind(py).read_to_string(out))
    }
}

impl<const READ: bool, const SEEK: bool, const FILENO: bool> Write
    for PyBinaryIO<READ, true, SEEK, FILENO>
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Python::attach(|py| self.bind(py).write(buf))
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        Python::attach(|py| self.bind(py).write_all(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Python::attach(|py| self.bind(py).flush())
    }
}

impl<const READ: bool, const WRITE: bool, const FILENO: bool> Seek
    for PyBinaryIO<READ, WRITE, true, FILENO>
{
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        Python::attach(|py| self.bind(py).seek(pos))
    }
}
