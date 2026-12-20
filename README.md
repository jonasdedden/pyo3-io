# pyo3-io

Accept Python file objects in Rust, **typed by what they hold and what you need from them**.

```rust,no_run
use pyo3::prelude::*;
use pyo3_io::{PyBinaryRead, PyTextWrite};
use std::io::Read;

#[pyfunction]
fn checksum(mut source: PyBinaryRead) -> PyResult<u32> {
    let mut bytes = Vec::new();
    source.read_to_end(&mut bytes)?; // it's a std::io::Read
    Ok(bytes.iter().map(|&b| u32::from(b)).sum())
}

#[pyfunction]
fn greet(mut out: PyTextWrite, name: &str) -> PyResult<()> {
    out.write_all_str(&format!("Hello, {name}!\n"))?; // text in, text out
    Ok(())
}
```

```python
# ✅ the right mode and capability
checksum(open("data.bin", "rb"))
checksum(io.BytesIO(b"abc"))
greet(sys.stdout, "world")
greet(io.StringIO(), "world")

# ❌ text where bytes are expected, and the other way round
checksum(open("data.txt"))        # TypeError: expected a binary file-like object, got the text object TextIOWrapper ...
greet(io.BytesIO(), "world")      # TypeError: expected a text file-like object, got the binary object BytesIO ...

# ❌ missing capability: writing to a read-only file, reading a write-only one
greet(open("data.txt"), "world")  # TypeError: object of type TextIOWrapper reports writable() is False ...
checksum(open("out.bin", "wb"))   # TypeError: object of type BufferedWriter reports readable() is False ...

# ❌ not a file at all, or already closed
checksum(object())                # TypeError: object of type object has no .read() method ...
closed = open("data.bin", "rb")
closed.close()
checksum(closed)                  # ValueError: I/O operation on closed file
```

## Comparison to `pyo3-file` and `pyo3-filelike`

Both work well for the common case: a binary file opened with `"rb"`. The differences show up at
the edges: text streams, wrong arguments, objects without a file descriptor.

|  | **pyo3-io** | [`pyo3-file`](https://crates.io/crates/pyo3-file) 0.19 | [`pyo3-filelike`](https://crates.io/crates/pyo3-filelike) 0.5 |
|---|:---:|:---:|:---:|
| **Correctness** | | | |
| Read an `io.StringIO` | ✅ | ✅ | ✅ |
| Write non-ASCII text | ✅ | ✅ | — no text writer |
| Text file passed where bytes are expected | ✅ `TypeError` up front | ⚠️ silently re-encoded to UTF-8 | 💥 panics, or fails on first read |
| Seek in a text stream | ✅ `tell` / `seek_to` | ⚠️ as byte offsets | — |
| **Stability** | | | |
| `fileno()` on an object without one | ✅ `OSError` | 💥 panics | 💥 panics |
| Bytes written to a text stream | ✅ `TypeError` up front | ⚠️ `OSError` on the first non-UTF-8 write | — |
| **Type safety** | | | |
| Compiler rejects Rust code that treats text as bytes | ✅ | ❌ | ✅ |
| Compiler rejects Rust code that writes to a read-only argument | ✅ | ❌ | ❌ |
| Typed Python stubs | ✅ a precise `Protocol` per signature (opt-in) | `SupportsRead` or `SupportsWrite` of `Any` (opt-in) | `Any` |
| **Features** | | | |
| `std::io::{Read, Write, Seek}` for binary | ✅ | ✅ | ✅ |
| Text API counted in characters | ✅ `read_chars`, `write_str` | ❌ | ❌ |
| Keep a chunk as Python's own `bytes`, no copy into Rust | ✅ `read_bytes`, `read_bytes_exact` | ❌ copy into a `&mut [u8]` | ❌ copy into a `&mut [u8]` |
| Read a `RawIOBase` that only implements `readinto` | ✅ calls `readinto` from 8 KiB | via `RawIOBase.read`: an extra `bytearray` and copy | via `RawIOBase.read`: an extra `bytearray` and copy |
| **Performance** (1 MiB, vs. pyo3-io) | | | |
| `read_to_end` | ✅ | 1.4–2.2× slower | 1.4–2.2× slower |
| Peak memory, 16 MiB `read_to_end` | ✅ +18 MiB | +33 MiB | +33 MiB |
| Small (64 B) reads and writes | ✅ | 1.1× slower | 1.5–2.1× slower |
| Text: read a whole stream | ✅ | 1.8–2.2× slower | 2.3–2.5× slower |
| Text: write | ✅ | 1.5–2.0× slower | — |
| Fetch one 16 MiB range, e.g. a Parquet column chunk (`BytesIO` slice, raw file, `readinto`-only reader) | ✅ `read_bytes`: +16 MiB | `read_exact`: 3.4–5.6× slower, +32 MiB | `read_exact`: 3.4–5.5× slower, +32 MiB |
| `read_to_end` from a `readinto`-only `RawIOBase` | ✅ | 1.8× slower | 1.8× slower |
| Constructing a wrapper | 🐌 0.16–0.18 µs (type and mode checks at creation) | ✅ 0.08 µs | ✅ 0.05–0.18 µs |

The failure cases are pinned by tests that run the crates side by side
([`test_vs_pyo3_file.py`](pytests/python/test_vs_pyo3_file.py),
[`test_vs_pyo3_filelike.py`](pytests/python/test_vs_pyo3_filelike.py)) and fail if either crate
changes its behaviour. Performance numbers come from `pytests/bench.py`; the full results are in
[pytests/README.md](pytests/README.md#measured-results).

For example, a Parquet reader fetches each column chunk as one large range. With
`read_bytes_exact`, it keeps the `bytes` Python returned: one allocation and no copy into Rust.
The other crates allocate a Rust buffer as well and copy into it, which takes 3.4–5.6× the CPU time
and twice the peak memory. A whole `BytesIO` comes back as its own backing object, in 1.4 µs instead
of 0.9 ms. Many custom readers subclass `io.RawIOBase` and implement only `readinto`, as the `io`
documentation recommends. For those, the inherited `read` adds a `bytearray` and another copy, and
pyo3-io avoids that too.

## Usage

### Pick a type by name

Every type name is built from three parts:

```text
Py ─┬─ Binary ─┬── Read ── Write ── Seek ── Fileno
    └─ Text ───┘   ╰─── one or more, in order ───╯
    exactly one
```

So `PyBinaryRead`, `PyTextReadSeek`, `PyBinaryReadWriteSeek`, `PyTextWriteFileno`, … all exist.
Only the methods you asked for are available. The full list is in [`aliases`].

All of them work directly as `#[pyfunction]` arguments. Python callers can pass real files,
`io.BytesIO`/`io.StringIO`, or any object with the right methods.

### Binary streams are `std::io`

Binary wrappers implement `Read`, `Write` and `Seek`, so they plug into any Rust crate that
takes a reader or writer:

```rust,no_run
use pyo3::prelude::*;
use pyo3_io::{PyBinaryRead, PyBinaryWrite};
use std::io::{BufRead, BufReader, Write};

#[pyfunction]
fn count_lines(source: PyBinaryRead) -> PyResult<usize> {
    Ok(BufReader::new(source).lines().count())
}

#[pyfunction]
fn copy(mut from: PyBinaryRead, mut to: PyBinaryWrite) -> PyResult<u64> {
    let copied = std::io::copy(&mut from, &mut to)?;
    to.flush()?;
    Ok(copied)
}
```

### Keep a binary chunk without copying it

On a bound binary reader, `read_bytes(size)` calls Python's `read(size)` once. It returns the
original `bytes` object or takes an immutable snapshot of another buffer, such as a `bytearray`
or strided `memoryview`. A short read is valid. `read_bytes_exact(size)` keeps reading until
it has exactly `size` bytes; it is still zero-copy when the first call returns them all.

```rust,no_run
use pyo3::{prelude::*, pybacked::PyBackedBytes};
use pyo3_io::PyBinaryRead;

fn next_chunk(py: Python<'_>, source: &PyBinaryRead) -> std::io::Result<PyBackedBytes> {
    let chunk = source.bind(py).read_bytes(8 * 1024 * 1024)?;
    Ok(chunk.into()) // keep the bytes accessible as &[u8] even after detaching
}
```

For a positive request, empty bytes mean EOF. `None` means `WouldBlock`, not EOF. Each call
makes exactly one Python call, so `Interrupted` is returned rather than retried.

Many custom readers subclass `io.RawIOBase` and implement only `readinto`. The inherited
`read(n)` zero-fills a `bytearray(n)`, calls `readinto` and copies the result into a new
`bytes`. When an object's `read` is inherited from `io.RawIOBase` or `io.BufferedIOBase`, every
binary read of at least 8 KiB calls `readinto` on a new `bytes` instead, saving the second
allocation and the copy. Below that, the per-call overhead of `readinto` outweighs the copy.
`read_bytes_exact` fills that `bytes` in place across short reads. A `readinto` that keeps a view
of its buffer, which the `io` documentation forbids, fails with `InvalidData`, so a returned
`bytes` can never change afterwards. (Under the limited API before Python 3.11, which lacks the
buffer protocol, `read` is always used.)

### Text streams count characters

Text wrappers deliberately don't implement `std::io`. Python text is characters, not bytes, so
they get their own small API:

```rust,no_run
use pyo3::prelude::*;
use pyo3_io::{PyTextRead, PyTextReadSeek, PyTextWrite};

#[pyfunction]
fn shout(mut source: PyTextRead, mut out: PyTextWrite) -> PyResult<()> {
    let text = source.read_to_string()?;
    out.write_all_str(&text.to_uppercase())?;
    Ok(())
}

#[pyfunction]
fn peek(mut source: PyTextReadSeek) -> PyResult<String> {
    let start = source.tell()?;           // an opaque position, like Python's
    let head = source.read_chars(80)?;    // at most 80 characters, not bytes
    source.seek_to(&start)?;
    Ok(head)
}
```

Need a specific encoding? Decide it in Python, where it belongs:

```python
peek(open("legacy.txt", encoding="latin-1"))
peek(io.TextIOWrapper(raw_stream, encoding="utf-16"))
```

### Detached or bound: who holds the GIL

Every wrapper comes in two forms:

|  | Detached: `PyBinaryRead`, … | Bound: `.bind(py)` / `.into_bound(py)` |
|---|---|---|
| Holds | its own reference to the object | a `Python<'py>` token |
| Attaches to Python | by itself, on every call | never, you already are |
| Release the GIL, move to another thread | ✅ `Send + 'static` | ❌ tied to `'py` |
| 64 B reads over 1 MiB (see [benchmarks](pytests/README.md#measured-results)) | 419 µs | 373 µs (1.12× faster) |

**Detached** is what `#[pyfunction]` arguments give you, and it shines when Rust does the heavy
lifting. Release the GIL, and each read re-attaches only for as long as it takes:

```rust,no_run
use pyo3::prelude::*;
use pyo3_io::PyBinaryRead;
use std::io::Read;

#[pyfunction]
fn digest(py: Python<'_>, mut source: PyBinaryRead) -> PyResult<usize> {
    py.detach(move || {
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0;
        loop {
            match source.read(&mut buf)? {
                0 => return Ok(total),
                n => total += n, // hash `buf[..n]` here, other Python threads keep running
            }
        }
    })
}
```

**Bound** pays off when you hold the GIL anyway, e.g. to build Python objects as you read. There is
no attaching per call, which adds up over many small reads:

```rust,no_run
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyList};
use pyo3_io::PyBinaryRead;
use std::io::{ErrorKind, Read};

/// Splits a stream of `u32`-length-prefixed records into a list of `bytes`.
#[pyfunction]
fn records<'py>(py: Python<'py>, source: PyBinaryRead) -> PyResult<Bound<'py, PyList>> {
    let mut source = source.into_bound(py);
    let records = PyList::empty(py);
    let mut header = [0u8; 4];
    loop {
        match source.read_exact(&mut header) {
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(records),
            result => result?,
        }
        let mut record = vec![0u8; u32::from_le_bytes(header) as usize];
        source.read_exact(&mut record)?;
        records.append(PyBytes::new(py, &record))?;
    }
}
```

### Typed Python stubs (experimental)

With the `experimental-inspect` feature, every argument is described by a precise `Protocol` in
PyO3's generated stubs, so type checkers catch a text file passed where bytes are expected:

```python
def checksum(source: SupportsBinaryRead) -> int: ...

class SupportsBinaryRead(Protocol):
    def read(self, size: int, /) -> ReadableBuffer | None: ...
```

Enabling the feature is not enough on its own yet: writing these protocols into a `.pyi` needs a
custom build of PyO3's `pyo3-introspection` stub generator with `attach_to_root` support.

## Development

See [pytests/README.md](pytests/README.md) for running the test suite, rustdoc checks and
benchmarks.
