<p align="center">
  <img src="https://raw.githubusercontent.com/jonasdedden/pyo3-io/main/assets/banner.svg" width="880" alt="pyo3-io: Python file objects in, typed Rust readers and writers out. A binary file passed as PyBinaryRead becomes a std::io::Read. sys.stdout passed as PyTextWrite takes a &str. A text file passed as PyBinaryRead raises a TypeError up front.">
</p>

<p align="center">
  <a href="https://crates.io/crates/pyo3-io"><img src="https://img.shields.io/crates/v/pyo3-io?logo=rust&color=e76624" alt="crates.io version"></a>
  <a href="https://docs.rs/pyo3-io"><img src="https://img.shields.io/docsrs/pyo3-io?logo=docsdotrs" alt="docs.rs"></a>
  <a href="https://github.com/jonasdedden/pyo3-io/actions/workflows/ci.yml"><img src="https://github.com/jonasdedden/pyo3-io/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="https://github.com/jonasdedden/pyo3-io/blob/main/Cargo.toml"><img src="https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fjonasdedden%2Fpyo3-io%2Fmain%2FCargo.toml&query=%24.package.rust-version&label=MSRV&color=257de0&logo=rust" alt="Minimum supported Rust version"></a>
  <a href="https://github.com/PyO3/pyo3"><img src="https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fjonasdedden%2Fpyo3-io%2Fmain%2FCargo.toml&query=%24.dependencies.pyo3&label=PyO3&color=257de0" alt="PyO3 version"></a>
  <img src="https://img.shields.io/badge/python-3.11%2B-257de0?logo=python&logoColor=white" alt="Tested on Python 3.11 and newer">
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-59636e" alt="License: MIT or Apache-2.0"></a>
</p>

Take a Python file object as a `#[pyfunction]` argument and use it like any Rust reader or writer. The type says whether you want bytes or text and what you will do with it. Python callers who pass the wrong thing get a clear `TypeError` before your code runs.

```toml
[dependencies]
pyo3 = "0.30"
pyo3-io = "0.1"
```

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
checksum(open("data.bin", "rb"))   # ✅
checksum(io.BytesIO(b"abc"))       # ✅
greet(sys.stdout, "world")         # ✅

# ❌ TypeError: expected a binary file-like object, got the text object TextIOWrapper ...
checksum(open("data.txt"))
# ❌ TypeError: object of type TextIOWrapper reports writable() is False ...
greet(open("data.txt"), "world")
# ❌ TypeError: object of type object has no .read() method ...
checksum(object())
```

## Performance

The plots compare pyo3-io with [`pyo3-file`](https://crates.io/crates/pyo3-file) 0.19 and [`pyo3-filelike`](https://crates.io/crates/pyo3-filelike) 0.5 on a simulated remote file, where every Python call costs a 10 ms round trip. Further right is faster, further down is cheaper.

**Reading a whole file** with `read_to_end`, from 1 to 256 MiB. At 16 MiB, pyo3-io needs half the time and half the calls.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/jonasdedden/pyo3-io/main/assets/read-to-end-dark.svg">
  <img src="https://raw.githubusercontent.com/jonasdedden/pyo3-io/main/assets/read-to-end-light.svg" width="880" alt="Three plots of throughput against CPU time, peak RAM and Python calls for files of 1 to 256 MiB. pyo3-io is faster and cheaper than pyo3-file and pyo3-filelike at every size. At 16 MiB it makes 10 calls instead of 21 and peaks at 1.2 times the file size instead of 2.1 times.">
</picture>

**Streaming a 64 MiB file** in chunks of 1 to 16 MiB. `read_bytes` keeps Python's own `bytes` instead of copying them, which halves the peak RAM.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/jonasdedden/pyo3-io/main/assets/streaming-dark.svg">
  <img src="https://raw.githubusercontent.com/jonasdedden/pyo3-io/main/assets/streaming-light.svg" width="880" alt="Two plots of throughput against peak RAM and CPU time for chunks of 1 to 16 MiB. With 16 MiB chunks, pyo3-io read_bytes peaks at 16 MiB of RAM, pyo3-file and pyo3-filelike at 32 MiB.">
</picture>

What it costs: creating a wrapper takes about 0.2 µs instead of 0.1 µs, because that is when the checks run. Plain `read(&mut buf)` calls with large buffers perform the same in all three crates. The [benchmark notes](https://github.com/jonasdedden/pyo3-io/blob/main/pytests/README.md#measured-results) have the numbers for local files, small reads, writes and text.

## Why not `pyo3-file` or `pyo3-filelike`?

Both work well for a binary file opened with `"rb"`. The difference is what happens at the edges:

| | **pyo3-io** | `pyo3-file` | `pyo3-filelike` |
|---|:---:|:---:|:---:|
| Text file passed where bytes are expected | ✅ `TypeError` up front | ⚠️ silently re-encoded | 💥 panics or fails on first read |
| `fileno()` on an object without one | ✅ `OSError` | 💥 panics | 💥 panics |
| Bytes written to a text stream | ✅ `TypeError` up front | ⚠️ `OSError` if not UTF-8 | no text writer |
| Seeking in text | ✅ like Python's `tell` and `seek` | ⚠️ as byte offsets | ❌ |
| Reading text by characters | ✅ | ❌ | ❌ |
| Compiler rejects bytes and text mix-ups | ✅ | ❌ | ✅ |
| Compiler rejects writing to a reader | ✅ | ❌ | ❌ |
| Keeping Python's `bytes` without a copy | ✅ | ❌ | ❌ |

[Side-by-side tests](https://github.com/jonasdedden/pyo3-io/tree/main/pytests/python) run all three crates on the failure cases, so this table can't quietly go stale.

## Usage

### Pick a type

Type names are built from what the file holds and what you need from it:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/jonasdedden/pyo3-io/main/assets/names-dark.svg">
  <img src="https://raw.githubusercontent.com/jonasdedden/pyo3-io/main/assets/names-light.svg" width="880" alt="Py, then Binary or Text, then one or more of Read, Write, Seek and Fileno in this order. For example PyBinaryRead, PyTextReadSeek or PyBinaryReadWriteSeek.">
</picture>

You only get the methods you asked for. The docs have [the full list](https://docs.rs/pyo3-io/latest/pyo3_io/aliases/).

### Binary files are `std::io`

Binary types implement `Read`, `Write` and `Seek`, so they work with any crate that takes a reader or writer.

```rust,no_run
use pyo3::prelude::*;
use pyo3_io::PyBinaryRead;
use std::io::{BufRead, BufReader};

#[pyfunction]
fn count_lines(source: PyBinaryRead) -> PyResult<usize> {
    Ok(BufReader::new(source).lines().count())
}
```

### Text files count characters

Python text is characters, not bytes, so text types have their own small API. The encoding is chosen in Python, for example with `open("legacy.txt", encoding="latin-1")`.

```rust,no_run
use pyo3::prelude::*;
use pyo3_io::PyTextReadSeek;

#[pyfunction]
fn peek(mut source: PyTextReadSeek) -> PyResult<String> {
    let start = source.tell()?;
    let head = source.read_chars(80)?; // at most 80 characters, not bytes
    source.seek_to(&start)?;
    Ok(head)
}
```

### Skip the copy

`read_bytes(size)` makes one Python call and hands you the `bytes` object it returned. Like any read it may come back short, and empty means the end of the file. Use `read_bytes_exact(size)` to get all of it.

```rust,no_run
use pyo3::{prelude::*, pybacked::PyBackedBytes};
use pyo3_io::PyBinaryRead;

fn next_chunk(py: Python<'_>, source: &PyBinaryRead) -> std::io::Result<PyBackedBytes> {
    let chunk = source.bind(py).read_bytes(8 * 1024 * 1024)?;
    Ok(chunk.into()) // a &[u8] that also works without the GIL
}
```

### Work without the GIL

Arguments arrive detached: they are `Send` and attach to Python only while they read or write. Release the GIL, and other Python threads keep running while Rust does the heavy lifting.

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
                n => total += n, // hash `buf[..n]` here
            }
        }
    })
}
```

If you hold the GIL anyway, `source.into_bound(py)` saves attaching on every call. That makes many small reads about 1.15× faster.

### Typed Python stubs (experimental)

With the `experimental-inspect` feature, PyO3's generated stubs describe each argument as a precise `Protocol`, so type checkers catch wrong files too. Generating the `.pyi` still needs a custom build of `pyo3-introspection` with `attach_to_root` support.

```python
def checksum(source: SupportsBinaryRead) -> int: ...

class SupportsBinaryRead(Protocol):
    def read(self, size: int, /) -> ReadableBuffer | None: ...
```

## Contributing

Issues and pull requests are welcome. [pytests/README.md](https://github.com/jonasdedden/pyo3-io/blob/main/pytests/README.md) explains how to run the tests and benchmarks and redraw the plots.

## License

Licensed under either of [Apache License 2.0](https://github.com/jonasdedden/pyo3-io/blob/main/LICENSE-APACHE) or [MIT](https://github.com/jonasdedden/pyo3-io/blob/main/LICENSE-MIT), at your option. Contributions are dual-licensed the same way, without additional terms.
