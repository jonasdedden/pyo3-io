//! [`std::io`] implementations for binary files, which pass bytes through undecoded.

use crate::{readinto, BinaryPayload, BoundPyBinaryIO, Error, PyBinaryIO};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBytes, PyMemoryView, PyType};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    /// outweighs the copy, and not after reads that returned little of what was asked for, as
    /// `readinto` needs all of it zeroed. Which `read` the object inherits is checked once, when
    /// the wrapper is created.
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
        if size > 0 && size >= self.min_readinto {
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
        let py = obj.py();
        let joined = PyBytes::new(py, b"").call_method1(intern!(py, "join"), (chunks,))?;
        Ok(joined.cast_into().map_err(PyErr::from)?)
    }

    /// One read of at most `size` bytes: a `bytes` whose first `len` bytes are the data.
    #[inline]
    fn read_chunk(&self, size: usize) -> io::Result<(Bound<'py, PyBytes>, usize)> {
        if size < self.min_readinto {
            return self.call_read(size);
        }
        let result = if self.sparse_reads.expected() {
            self.call_read(size)
        } else {
            readinto::read_into_new(self.as_py_object(), size, false)
        };
        self.sparse_reads.after_read(&result, size);
        result
    }

    #[inline]
    fn call_read(&self, size: usize) -> io::Result<(Bound<'py, PyBytes>, usize)> {
        let obj = self.as_py_object();
        let result = obj.call_method1(intern!(obj.py(), "read"), (size,))?;
        let bytes = match result.cast_into::<PyBytes>() {
            Ok(bytes) => bytes,
            Err(err) => snapshot(&err.into_inner(), size)?,
        };
        let len = bytes.as_bytes().len();
        check_size(len, size)?;
        Ok((bytes, len))
    }
}

pub(crate) fn check_size(got: usize, asked: usize) -> io::Result<()> {
    if got > asked {
        return Err(Error::OverlongRead { got, asked }.into());
    }
    Ok(())
}

fn snapshot<'py>(result: &Bound<'py, PyAny>, size: usize) -> io::Result<Bound<'py, PyBytes>> {
    if result.is_none() {
        return Err(Error::would_block_read().into());
    }
    let py = result.py();
    let view = PyMemoryView::from(result).map_err(Error::wrong_payload::<BinaryPayload>)?;
    // Reject oversized buffers before allocating a copy. len(view) counts elements, not bytes.
    check_size(view.getattr(intern!(py, "nbytes"))?.extract()?, size)?;
    // The buffer may be mutable or strided.
    let bytes = view.call_method0(intern!(py, "tobytes"))?;
    Ok(bytes.cast_into().map_err(PyErr::from)?)
}

/// The smallest read [`read_to_end`](Read::read_to_end) makes, as std's default buffer.
const MIN_BULK_READ: usize = 8 * 1024;
/// Reads from a fast source stop growing here, keeping each `bytes` Python allocates below glibc's
/// 128 KiB mmap threshold: page faults on larger ones cost more than the calls.
const MAX_LOCAL_READ: usize = 64 * 1024;
/// The pieces in which `read_exact` reads a fast [local](is_local) file. Larger than
/// [`MAX_LOCAL_READ`], as threads that read files at the same time wait for each other's GIL with
/// every call. All pieces have the same size, so the allocator can reuse the memory of the last one.
const LOCAL_PIECE: usize = 256 * 1024;
/// A 64 KiB read takes a fast source some 10 µs. From this long on, assume a round trip per call,
/// so that asking for more at once pays for its page faults.
const ROUND_TRIP: Duration = Duration::from_micros(100);
/// Bulk reads that pay round trips double up to this. From there they stay at half of what has
/// been read, still few calls without the memory of doubling, if that [pays](MIN_GAIN).
const MAX_DOUBLED_READ: usize = 4 * 1024 * 1024;
/// Once a local source turned out to be slow, `read_exact` asks for half of the buffer at once, but
/// at least this much. Asking for all of it would hold a second copy of it in memory, and asking for
/// less takes more waits, of 100 ms each while several threads are busy.
const MIN_SLOW_READ: usize = 64 * 1024 * 1024;
/// How many times less time per byte large reads have to take than the first ones, to grow beyond
/// [`MAX_DOUBLED_READ`]. With round trips it is far more, but a slow link or a decompressor takes as
/// long per byte however much is asked for, and growing would only add page faults.
const MIN_GAIN: f64 = 4.0;

/// Whether `obj` reads from memory or a plain file, directly or through a buffer or wrapper that
/// exposes it as `raw`, so that a call costs next to nothing unless it has to wait for the GIL.
fn is_local(obj: &Bound<'_, PyAny>) -> PyResult<bool> {
    static BYTES_IO: PyOnceLock<Py<PyType>> = PyOnceLock::new();
    static FILE_IO: PyOnceLock<Py<PyType>> = PyOnceLock::new();
    let py = obj.py();
    let source = raw_source(obj).get_type();
    Ok(source.is(BYTES_IO.import(py, "io", "BytesIO")?)
        || source.is(FILE_IO.import(py, "io", "FileIO")?))
}

/// What `obj` exposes as `raw`, or else `obj` itself.
fn raw_source<'py>(obj: &Bound<'py, PyAny>) -> Bound<'py, PyAny> {
    let raw = obj.getattr_opt(intern!(obj.py(), "raw")).ok().flatten();
    raw.unwrap_or_else(|| obj.clone())
}

/// Whether a [local](is_local) source cannot seek, like a pipe, which Python opens as a plain file
/// too. Reads then wait for whoever writes to it, and return what is there however much they ask for:
/// at most 64 KiB, unless the pipe was enlarged.
/// A wrapper may refuse to seek in a file that could, so this asks the file itself.
fn is_stream(obj: &Bound<'_, PyAny>) -> bool {
    let source = raw_source(obj);
    crate::io_answer(source.call_method0(intern!(obj.py(), "seekable"))) == Some(false)
        // On Windows, pipes claim that they can seek, at least up to Python 3.14.
        || (cfg!(windows) && is_fifo(&source).unwrap_or(false))
}

/// Whether the file descriptor of `source` is a pipe. Fails if it has none.
fn is_fifo(source: &Bound<'_, PyAny>) -> PyResult<bool> {
    const S_IFMT: u32 = 0o170_000;
    const S_IFIFO: u32 = 0o010_000;
    let py = source.py();
    let fd = source.call_method0(intern!(py, "fileno"))?;
    let stat = py
        .import(intern!(py, "os"))?
        .call_method1(intern!(py, "fstat"), (fd,))?;
    let mode: u32 = stat.getattr(intern!(py, "st_mode"))?.extract()?;
    Ok(mode & S_IFMT == S_IFIFO)
}

/// Notices when an object that inherits `RawIOBase.read` keeps returning far less than asked for,
/// like a socket does, or nothing yet, like a non-blocking one.
///
/// `readinto` gets a zeroed buffer, so such a read costs as much as a full one: some 200 µs for
/// 5 MiB, against 2 µs through `RawIOBase.read`, which does not zero its buffer. But that takes
/// several times as long if much arrives, as it copies that. So it is only used after
/// [`MIN_SPARSE_READS`], and until more arrives again. Both ask for the same size.
///
/// `None` for all other objects: `BufferedIOBase` has no such `read` to use instead.
#[derive(Clone)]
pub(crate) struct SparseReads(Option<Arc<AtomicU8>>);

/// Reads that return less than this fraction of what was asked for are faster through `read`.
const SPARSE: usize = 8;
/// How many such reads in a row it takes to expect another one. More than one, as a source may hand
/// out large blocks, each with a small rest at the end.
const MIN_SPARSE_READS: u8 = 2;

impl SparseReads {
    /// `min_readinto` is only between its extremes for objects that inherit `RawIOBase.read`.
    pub(crate) fn new(min_readinto: usize) -> Self {
        Self((1..usize::MAX).contains(&min_readinto).then(Arc::default))
    }

    /// Whether the next read likely returns little.
    fn expected(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|in_a_row| in_a_row.load(Relaxed) >= MIN_SPARSE_READS)
    }

    fn after_read(&self, result: &io::Result<(Bound<'_, PyBytes>, usize)>, asked: usize) {
        let Some(in_a_row) = &self.0 else { return };
        let sparse = match result {
            // The end of the file says nothing about reads after seeking back.
            Ok((_, 0)) => return,
            Ok((_, got)) => *got < asked / SPARSE,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => true,
            Err(_) => return,
        };
        // Threads that share the file may miss each other's reads here, which only costs time.
        let count = if sparse {
            in_a_row.load(Relaxed).saturating_add(1)
        } else {
            0
        };
        in_a_row.store(count, Relaxed);
    }
}

/// Notices when reads from a [local](is_local) source have to wait for the GIL.
///
/// A file read releases the GIL, and while another thread runs Python code, getting it back takes
/// some 5 ms, every time. Larger reads save such waits, but not those for a disk, which mostly take
/// well below [`LONG_WAIT`], as the system reads ahead. Not every read has to wait, as Python's
/// buffer may answer several after each one that reaches the file.
///
/// Kept with the file, so that `read_exact` does not have to find out again on every call.
#[derive(Clone, Copy, Default)]
pub(crate) struct SlowReads {
    /// The time that long reads took, less a [`ROUND_TRIP`] for each other read since, and less
    /// what [large reads](Self::after_large_read) used up.
    waited: Duration,
    /// Whether the source [is a stream](is_stream), once known. Asking on every call made calls for
    /// 65 KiB half as slow again on Windows, where it takes an `os.fstat`.
    is_stream: Option<bool>,
}

/// Shorter reads do not count as waiting for the GIL.
const LONG_WAIT: Duration = Duration::from_millis(1);
/// A source is slow from this much waiting on: a bit less than a single wait for the GIL, as every
/// further one costs as much again.
const MIN_WAITED: Duration = Duration::from_millis(4);
/// Bounds [`SlowReads::waited`] to what one wait costs while several threads are busy.
const MAX_WAITED: Duration = Duration::from_millis(100);
/// Large reads use up [`SlowReads::waited`] by this fraction of their time, so that finding out
/// whether small ones still wait adds about as much.
const RETRY_SHARE: u32 = 16;

impl SlowReads {
    fn is_slow(self) -> bool {
        self.waited >= MIN_WAITED
    }

    /// Whether the source is slow, given that its last read took `elapsed`.
    fn is_slow_after(&mut self, elapsed: Duration) -> bool {
        self.waited = if elapsed >= LONG_WAIT {
            (self.waited + elapsed).min(MAX_WAITED)
        } else {
            self.waited.saturating_sub(ROUND_TRIP)
        };
        self.is_slow()
    }

    /// Accounts for a read of more than [`LOCAL_PIECE`], made because the source is slow. It
    /// takes long whether or not it had to wait, so it only brings closer the next small read,
    /// which tells: if that is slow, the source is slow again at once.
    fn after_large_read(&mut self, elapsed: Duration) {
        self.waited = self.waited.saturating_sub(elapsed / RETRY_SHARE);
    }
}

impl<const WRITE: bool, const SEEK: bool, const FILENO: bool>
    BoundPyBinaryIO<'_, true, WRITE, SEEK, FILENO>
{
    /// [`is_stream`], but asking only once.
    fn is_stream(&mut self) -> bool {
        if let Some(known) = self.slow_reads.is_stream {
            return known;
        }
        let answer = is_stream(self.as_py_object());
        self.slow_reads.is_stream = Some(answer);
        answer
    }

    /// Fills `buf`, asking for all that is missing at once.
    #[inline]
    fn fill(&mut self, buf: &mut [u8]) -> io::Result<()> {
        if buf.len() >= self.min_readinto {
            buf.copy_from_slice(self.read_bytes_exact(buf.len())?.as_bytes());
            return Ok(());
        }
        // `Take` keeps std's `read_exact`, which loops over `read`.
        self.take(buf.len() as u64).read_exact(buf)
    }
}

impl<const WRITE: bool, const SEEK: bool, const FILENO: bool> Read
    for BoundPyBinaryIO<'_, true, WRITE, SEEK, FILENO>
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (bytes, len) = self.read_chunk(buf.len())?;
        buf[..len].copy_from_slice(&bytes.as_bytes()[..len]);
        Ok(len)
    }

    /// Std's contract, but asking a source that is not local for all of `buf` at once.
    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        if buf.len() <= MAX_LOCAL_READ || !is_local(self.as_py_object())? {
            return self.fill(buf);
        }
        if self.is_stream() {
            return buf
                .chunks_mut(MAX_LOCAL_READ)
                .try_for_each(|part| self.fill(part));
        }
        if buf.len() <= LOCAL_PIECE {
            return self.fill(buf);
        }
        let max = buf.len().div_ceil(2).max(MIN_SLOW_READ);
        let mut rest = buf;
        while !rest.is_empty() {
            let size = if self.slow_reads.is_slow() {
                max
            } else {
                LOCAL_PIECE
            };
            let (part, tail) = rest.split_at_mut(size.min(rest.len()));
            rest = tail;
            let is_large = part.len() > LOCAL_PIECE;
            let asked = Instant::now();
            self.fill(part)?;
            if is_large {
                self.slow_reads.after_large_read(asked.elapsed());
            } else {
                self.slow_reads.is_slow_after(asked.elapsed());
            }
        }
        Ok(())
    }

    /// Std's contract, but appending each `bytes` Python returns rather than zero-filling spare
    /// capacity to read into.
    fn read_to_end(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        let start = out.len();
        // Start from the capacity the caller reserved, if any, and grow while reads fill up.
        let mut size = match out.capacity() - start {
            0 => MAX_LOCAL_READ,
            reserved => reserved.clamp(MIN_BULK_READ, MAX_LOCAL_READ),
        };
        let started = Instant::now();
        let mut slow_reads = SlowReads::default();
        // The time per byte until reads turned out to take a round trip.
        let mut first_pace = None;
        loop {
            let asked = Instant::now();
            let (bytes, len) = match self.read_chunk(size) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if len == 0 {
                return Ok(out.len() - start);
            }
            let elapsed = asked.elapsed();
            out.extend_from_slice(&bytes.as_bytes()[..len]);
            let read = out.len() - start;
            if first_pace.is_none()
                && ((slow_reads.is_slow_after(elapsed) && !self.is_stream())
                    || (elapsed >= ROUND_TRIP && !is_local(self.as_py_object())?))
            {
                first_pace = Some(started.elapsed().as_secs_f64() / read as f64);
            }
            if len == size {
                let pace = elapsed.as_secs_f64() / len as f64;
                let max = match first_pace {
                    None => MAX_LOCAL_READ,
                    Some(first) if pace * MIN_GAIN < first => MAX_DOUBLED_READ.max(read / 2),
                    Some(_) => MAX_DOUBLED_READ,
                };
                size = (size * 2).min(max);
            } else if size >= self.min_readinto {
                // `readinto` zeroes all it asks for, and the next read likely only finds the end.
                size = (len * 2).clamp(MIN_BULK_READ, size);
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
            Ok(text) if out.is_empty() => *out = text,
            Ok(text) => out.push_str(&text),
            Err(err) => {
                result?;
                return Err(io::Error::new(io::ErrorKind::InvalidData, err.utf8_error()));
            }
        }
        result
    }
}

impl<const READ: bool, const SEEK: bool, const FILENO: bool> Write
    for BoundPyBinaryIO<'_, READ, true, SEEK, FILENO>
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let obj = self.as_py_object();
        crate::write::write(obj, PyBytes::new(obj.py(), buf), buf.len(), "bytes")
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
        Python::attach(|py| {
            let mut file = self.bind(py);
            let result = file.read_exact(buf);
            self.slow_reads = file.slow_reads;
            result
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The index of the read after which a local source counts as slow.
    fn slow_after(micros: impl IntoIterator<Item = u64>) -> Option<usize> {
        let mut slow_reads = SlowReads::default();
        micros
            .into_iter()
            .position(|read| slow_reads.is_slow_after(Duration::from_micros(read)))
    }

    #[test]
    fn a_local_source_is_slow_once_reads_waited_for_the_gil() {
        assert_eq!(slow_after([10; 1000]), None);
        // Waiting for a disk, or for fresh memory.
        assert_eq!(slow_after([160, 400, 10, 900].repeat(1000)), None);
        let seldom_long = [&[2000][..], &[10; 30]].concat();
        assert_eq!(slow_after(seldom_long.repeat(10)), None);
        // Waiting for the GIL, also after many fast reads.
        assert_eq!(slow_after([5000]), Some(0));
        assert_eq!(
            slow_after([&[10; 10_000][..], &[5000]].concat()),
            Some(10_000)
        );
        // Shorter waits add up, also with reads in between that Python's buffer answers.
        assert_eq!(slow_after([1100; 10]), Some(3));
        assert_eq!(slow_after([1500, 10].repeat(10)), Some(4));
    }

    #[test]
    fn a_slow_source_is_tried_again_after_enough_large_reads() {
        let millis = Duration::from_millis;
        let mut slow_reads = SlowReads::default();
        // How many large reads of 10 ms each it takes until the next small one.
        let large_reads = |slow_reads: &mut SlowReads| {
            let mut count = 0;
            while slow_reads.is_slow() {
                slow_reads.after_large_read(millis(10));
                count += 1;
            }
            count
        };
        assert!(slow_reads.is_slow_after(millis(5)));
        assert_eq!(large_reads(&mut slow_reads), 2);
        // One small read that still waits is enough to go on, at about 6% of the time.
        for _ in 0..10 {
            assert!(slow_reads.is_slow_after(millis(5)));
            assert!((7..=9).contains(&large_reads(&mut slow_reads)));
        }
        // Fast ones are not, and soon make up for all the waiting.
        for _ in 0..40 {
            assert!(!slow_reads.is_slow_after(Duration::from_micros(10)));
        }
        assert_eq!(slow_reads.waited, Duration::ZERO);
    }
}
