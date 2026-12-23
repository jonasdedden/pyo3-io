# Validation and benchmarks

Run from the repository root with Rust, Python, and `uv` available:

```sh
cargo test --doc
python3 pytests/check_rustdoc.py
./pytests/run-tests.sh
```

The Python tools and their settings are pinned in `pyproject.toml` and `uv.lock`, so `uv run mypy` in `pytests/` is the same check CI runs. Stub generation and benchmarks are opt-in:

```sh
PYO3_INTROSPECTION=/path/to/pyo3-introspection ./pytests/run-tests.sh --stubs
# Alternatively supply PYO3_CHECKOUT=/path/to/custom/pyo3 for the generator.
./pytests/run-tests.sh --bench
python pytests/bench.py --quick
python pytests/bench.py --profile release
python pytests/bench.py --memory --size 8388608
python3 pytests/bench.py --ranges --memory --size 16777216 --repeats 9
```

`--stubs` needs a PyO3 stub generator with `attach_to_root` support, and `pyright`. `bench.py` reports the median and spread of each workload; `--filter TEXT` runs only those whose label contains `TEXT`. `--memory` reports the peak process RSS of each binary bulk read, one fresh subprocess per case (Linux and macOS only).

## The README's plots

The plots read from an object whose `read` sleeps for 10 ms and then copies from memory. Every sample is a fresh process, and each figure is the median of five. The plotted numbers come from a 4-core Linux virtual machine with CPython 3.13.18, measured 2026-12-22.

`read_to_end` on that source:

| File | calls: pyo3-io | calls: others | peak RAM: pyo3-io | peak RAM: others |
|---:|---:|---:|---:|---:|
| 1 MiB | 6 | 17 | 2.3 MiB | 3.4 MiB |
| 4 MiB | 8 | 19 | 5.9 MiB | 9.4 MiB |
| 16 MiB | 10 | 21 | 20 MiB | 33 MiB |
| 64 MiB | 14 | 23 | 85 MiB | 129 MiB |
| 256 MiB | 17 | 25 | 312 MiB | 513 MiB |

An `io.BufferedReader` around the source evens out the calls that reach it: 11 instead of 13 at 16 MiB, but 16 instead of 15 at 64 MiB.

## Measured results

Median of three `python pytests/bench.py --repeats 9` runs, each figure itself the median of nine repeat means over ten calls: release build, otherwise idle Intel Core Ultra 7 258V, Linux 7.3, Python 3.14.10, measured 2026-12-20. Times are microseconds per complete operation, and every I/O row includes constructing one adapter. Factors are relative to the bound typed adapter, so above 1× is slower than it.

"n/a": `pyo3-filelike` has no text writer, and neither crate reads a count of characters.

| Workload | typed, bound | typed, detached | `pyo3-file` | `pyo3-filelike` |
|---|---:|---:|---:|---:|
| **Binary, `io.BytesIO`, 1 MiB** | | | | |
| construction only (read) | 0.164 | 0.163 | 0.084 (0.51×) | 0.184 (1.12×) |
| `read_to_end` | 39.0 | 38.7 | 83.9 (2.15×) | 85.4 (2.19×) |
| `read`, 64 B buffer | 352.6 | 405.0 | 407.0 (1.15×) | 751.1 (2.13×) |
| `read`, 4,096 B buffer | 30.5 | 31.2 | 30.8 (1.01×) | 37.6 (1.23×) |
| `read`, 65,536 B buffer | 34.0 | 34.4 | 33.8 (0.99×) | 34.9 (1.03×) |
| `write_all` 1,048,576 B × 1 | 54.0 | 54.4 | 53.7 (0.99×) | 54.0 (1.00×) |
| `write_all` 64 B × 16,384 | 434.7 | 477.5 | 465.8 (1.07×) | 806.7 (1.86×) |
| `write_all` 4,096 B × 256 | 35.0 | 36.0 | 34.4 (0.98×) | 42.1 (1.20×) |
| `write_all` 65,536 B × 16 | 32.3 | 32.4 | 32.1 (0.99×) | 32.7 (1.01×) |
| `write_all` 64 B × 16,384, then `flush` | 436.6 | 484.1 | 471.8 (1.08×) | 817.5 (1.87×) |
| **Binary, buffered temporary file, 1 MiB** | | | | |
| construction only (read) | 0.179 | 0.178 | 0.077 (0.43×) | 0.054 (0.30×) |
| `read_to_end` | 78.7 | 78.5 | 113.4 (1.44×) | 111.5 (1.42×) |
| `read`, 64 B buffer | 408.2 | 462.3 | 465.7 (1.14×) | 820.9 (2.01×) |
| `read`, 4,096 B buffer | 56.5 | 57.6 | 56.9 (1.01×) | 65.2 (1.15×) |
| `read`, 65,536 B buffer | 61.5 | 61.9 | 60.6 (0.99×) | 62.6 (1.02×) |
| `write_all` 1,048,576 B × 1 | 75.1 | 77.1 | 74.2 (0.99×) | 77.2 (1.03×) |
| `write_all` 64 B × 16,384 | 771.8 | 856.8 | 847.2 (1.10×) | 1,183.2 (1.53×) |
| `write_all` 4,096 B × 256 | 80.2 | 80.8 | 81.0 (1.01×) | 87.1 (1.09×) |
| `write_all` 65,536 B × 16 | 77.5 | 78.8 | 78.6 (1.01×) | 79.5 (1.02×) |
| `write_all` 64 B × 16,384, then `flush` | 813.4 | 893.8 | 878.9 (1.08×) | 1,233.1 (1.52×) |
| **Text, ASCII, 1 Mi characters, `io.StringIO`** | | | | |
| read whole stream | 176.2 | 184.4 | 310.4 (1.76×) | 408.9 (2.32×) |
| `read_chars(64)` until EOF | 705.0 | 771.2 | n/a | n/a |
| `read_chars(4,096)` until EOF | 204.0 | 200.8 | n/a | n/a |
| `read_chars(65,536)` until EOF | 248.2 | 247.9 | n/a | n/a |
| write 1,048,576 chars × 1 | 90.4 | 89.5 | 146.3 (1.62×) | n/a |
| write 64 chars × 16,384 | 648.4 | 751.8 | 1,087.0 (1.68×) | n/a |
| write 4,096 chars × 256 | 101.8 | 103.8 | 148.1 (1.46×) | n/a |
| write 65,536 chars × 16 | 80.7 | 81.8 | 133.1 (1.65×) | n/a |
| **Text, Unicode, 1 Mi characters, `io.StringIO`** | | | | |
| read whole stream | 791.5 | 800.0 | 1,746.6 (2.21×) | 1,981.3 (2.50×) |
| `read_chars(64)` until EOF | 1,998.6 | 2,050.3 | n/a | n/a |
| `read_chars(4,096)` until EOF | 851.6 | 853.2 | n/a | n/a |
| `read_chars(65,536)` until EOF | 854.7 | 865.6 | n/a | n/a |
| write 1,048,576 chars × 1 | 947.6 | 940.0 | 1,900.6 (2.01×) | n/a |
| write 64 chars × 16,384 | 2,513.8 | 2,561.3 | 3,886.5 (1.55×) | n/a |
| write 4,096 chars × 256 | 1,070.2 | 1,074.8 | 2,054.4 (1.92×) | n/a |
| write 65,536 chars × 16 | 978.2 | 979.9 | 1,934.0 (1.98×) | n/a |

Bulk `read_to_end` is faster because it appends each returned `bytes` rather than zero-filling growing buffers. With 4 KiB or larger chunks, Python allocating and copying the payload dominates, so all adapters are within noise.

These tables predate the current `read_to_end` sizing, which starts at 64 KiB instead of 8 KiB.

Reads from a `BytesIO` or a plain file, including through a wrapper that exposes it as `raw`, stay at 64 KiB, or 256 KiB for `read_exact`: page faults on larger allocations cost more than the extra calls. `read_exact` uses the larger size as threads that read files at the same time wait for each other's GIL with every call, but always stays at 64 KiB for a pipe, which by default hands over no more at once. That ends once reads of 1 ms or more add up to 4 ms, as a single one does while another thread runs Python code: a file read releases the GIL and then waits some 5 ms to get it back. Shorter waits, as for a disk, do not count, and neither do waits for whoever writes to a pipe, as larger reads would save neither. `read_exact` then asks for half of its buffer at once, or for 64 MiB if that is more, and does so in later calls too. Every now and then it tries 256 KiB again, taking about 6% of the time, and goes back to that once it is fast. `read_to_end` grows its reads as below. For any other source, `read_exact` asks for everything at once. `read_to_end` stays at 64 KiB until a call takes 100 µs or more, which looks like a round trip. From then on it doubles its reads up to 4 MiB. Later it asks for half of what it has already read, if its large reads take less than a quarter of the time per byte of its first ones. Over a slow link or from a decompressor they do not, and it stays at 4 MiB.

Peak process memory growth for one binary `read_to_end` of 16 MiB (`python pytests/bench.py --memory --size 16777216`, one fresh process per case). Growth is the peak minus the high-water mark before the read, so it includes the 16 MiB result itself:

| Source | typed, bound | typed, detached | `pyo3-file` | `pyo3-filelike` |
|---|---:|---:|---:|---:|
| `io.BytesIO` | +17.9 MiB | +18.4 MiB | +32.6 MiB | +32.5 MiB |
| buffered temporary file | +18.3 MiB | +17.9 MiB | +32.7 MiB | +32.7 MiB |

### Keeping a 16 MiB binary range

`--ranges` compares two bound reads of one range. `read_bytes` asks for it in one call.
`read_exact` fills a new zeroed `Vec`; `read_bytes` keeps Python's immutable result.
Neither path scans the data. The benchmark checks the contents separately, outside timing.

| Source | `read_exact` CPU | `read_bytes` CPU | `read_exact` peak RSS growth | `read_bytes` peak RSS growth |
|---|---:|---:|---:|---:|
| `BytesIO`, entire stream | 2,373 µs | 2.4 µs | +16.0 MiB | +0.1 MiB |
| `BytesIO`, first 16 MiB of a longer stream | 2,311 µs | 2,277 µs | +16.1 MiB | +16.0 MiB |
| Unbuffered temporary file, warm cache | 2,595 µs | 2,819 µs | +16.1 MiB | +16.0 MiB |

`read_exact` through `pyo3-file` or `pyo3-filelike` makes one 16 MiB call: 18.6–20.0 ms and
+32 MiB on the last two sources, 2.0 ms and +16 MiB on the first, where CPython then shares the
stream's own `bytes`. Neither crate can keep Python's `bytes`.

CPython can reuse the backing `bytes` for a whole `BytesIO` read. For a slice or a raw file,
Python still allocates the chunk; `read_bytes` avoids the second allocation and copy in Rust.
These are process CPU times, not disk latency: median of five ten-call means in a release build
on a Linux virtual machine, CPython 3.14.6, measured 2026-12-22. That is a different machine from
the tables above, so compare within this section only. RSS growth is measured in a fresh process
per case with the input already in place.

#### `readinto`-only readers

The `readinto-only` source is an `io.RawIOBase` subclass that implements only `readinto`, using
`os.readv` on an unbuffered temporary file. Its inherited `read` copies through a `bytearray`.
From 32 KiB, the crate calls `readinto` on a fresh `io.BytesIO` instead, and takes the `bytes` out
of it without a copy. Below that, creating the `BytesIO` and its view costs more than the copy it
saves: about 0.3 µs a call. From Python 3.15 on, `RawIOBase.read` makes no such copy, so only reads
that must fill the whole range still use `readinto`, which fills one buffer over several short
reads. The 16 MiB results below come from the same session as the table above,
when the crate exported the `bytes` through a buffer of its own, which was as fast at this size:

| `readinto-only`, one 16 MiB range | CPU | peak RSS growth |
|---|---:|---:|
| `read_bytes` | 2,682 µs | +16.1 MiB |
| `read_exact` | 18,884 µs | +32.2 MiB |
| `read_exact` via `pyo3-file` | 25,413 µs | +32.2 MiB |
| `read_exact` via `pyo3-filelike` | 25,460 µs | +32.1 MiB |

`bench.py` also reads this source through every adapter (`readinto-only read …` rows). In a later
session on a Linux virtual machine with CPython 3.13.18, a 1 MiB `read_to_end` took 94 µs, compared
with 175 µs via either other crate. In an earlier session, with 64 B, 4 KiB and 64 KiB buffers,
this crate was within 5% of `pyo3-file`, and `pyo3-filelike` was up to 1.15× slower.

`read_exact` still copies once into its zeroed `Vec`. Rust memory is never handed to Python:
a `readinto` could keep a view of it after the call returns.
