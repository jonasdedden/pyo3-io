from typing import Any, Protocol, SupportsIndex, type_check_only
from typing_extensions import Buffer

__all__ = ["bench_construct", "bench_read", "bench_text_read", "bench_text_write", "bench_write", "binary_everything", "binary_fileno", "binary_fileno_via_as_raw_fd", "binary_read_all", "binary_read_all_bound", "binary_read_exactly", "binary_read_write", "binary_seek_roundtrip", "binary_write", "filelike_fileno", "filelike_read_all", "filelike_read_once", "filelike_text_as_bytes", "filelike_text_read_all", "filelike_write", "legacy_fileno", "legacy_read_all", "legacy_read_all_text", "legacy_read_once", "legacy_write", "read_on_another_thread", "text_fileno", "text_read_all", "text_read_chars", "text_read_write", "text_seek_roundtrip", "text_write"]

@type_check_only
class _SupportsBinaryFileno(Protocol):
    def fileno(self, /) -> SupportsIndex: ...

@type_check_only
class _SupportsBinaryRead(Protocol):
    def read(self, size: int, /) -> Buffer | None: ...

@type_check_only
class _SupportsBinaryReadSeek(Protocol):
    def read(self, size: int, /) -> Buffer | None: ...
    def seek(self, offset: int, whence: int, /) -> SupportsIndex: ...

@type_check_only
class _SupportsBinaryReadWrite(Protocol):
    def read(self, size: int, /) -> Buffer | None: ...
    def write(self, data: bytes, /) -> SupportsIndex | None: ...

@type_check_only
class _SupportsBinaryReadWriteSeekFileno(Protocol):
    def fileno(self, /) -> SupportsIndex: ...
    def read(self, size: int, /) -> Buffer | None: ...
    def seek(self, offset: int, whence: int, /) -> SupportsIndex: ...
    def write(self, data: bytes, /) -> SupportsIndex | None: ...

@type_check_only
class _SupportsBinaryWrite(Protocol):
    def write(self, data: bytes, /) -> SupportsIndex | None: ...

@type_check_only
class _SupportsTextFileno(Protocol):
    def fileno(self, /) -> SupportsIndex: ...

@type_check_only
class _SupportsTextRead(Protocol):
    def read(self, size: int, /) -> str | None: ...

@type_check_only
class _SupportsTextReadSeek(Protocol):
    def read(self, size: int, /) -> str | None: ...
    def seek(self, offset: int, whence: int, /) -> int: ...
    def tell(self, /) -> int: ...

@type_check_only
class _SupportsTextReadWrite(Protocol):
    def read(self, size: int, /) -> str | None: ...
    def write(self, data: str, /) -> SupportsIndex | None: ...

@type_check_only
class _SupportsTextWrite(Protocol):
    def write(self, data: str, /) -> SupportsIndex | None: ...

def bench_construct(obj: Any, implementation: str, count: SupportsIndex) -> None:
    """
    Measures only construction and destruction, without performing an I/O operation.
    """

def bench_read(obj: Any, implementation: str, chunk: SupportsIndex, verify: bool) -> tuple[int, bytes | None]:
    """
    read_bytes and the *exact implementations request one range of `chunk` bytes. Other implementations
    read to EOF using read_to_end (chunk=0) or a reusable buffer (chunk>0).
    verify=true returns the content for untimed correctness checks only.
    """

def bench_text_read(obj: Any, implementation: str, chunk: SupportsIndex, verify: bool) -> tuple[int, str | None]:
    """
    chunk=0 reads the whole stream; positive chunks are typed-only `read_chars` calls.
    Returns the UTF-8 length, and with verify=true also the text.
    """

def bench_text_write(obj: Any, implementation: str, data: str, count: SupportsIndex, flush: bool) -> int:
    """
    Constructs once and writes `data` `count` times; filelike has no text writer.
    """

def bench_write(obj: Any, implementation: str, data: bytes, count: SupportsIndex, flush: bool) -> int:
    """
    Constructs once and reuses the borrowed input slice; flush is identical for all paths.
    """

def binary_everything(file: _SupportsBinaryReadWriteSeekFileno, data: bytes) -> tuple[int, int]: ...
def binary_fileno(file: _SupportsBinaryFileno) -> int: ...

def binary_fileno_via_as_raw_fd(file: _SupportsBinaryFileno) -> int:
    """
    Through `AsRawFd`, which panics where `fileno` returns an error.
    """

def binary_read_all(file: _SupportsBinaryRead) -> bytes:
    """
    Reads the whole stream with bounded reads and standard Rust retry semantics.
    """

def binary_read_all_bound(file: _SupportsBinaryRead) -> bytes:
    """
    The same read with the token held throughout: no attaching happens inside the loop.
    """

def binary_read_exactly(file: _SupportsBinaryRead, n: SupportsIndex) -> bytes:
    """
    One `read(n)` into a fixed buffer: exactly the bytes Python handed over.
    """

def binary_read_write(file: _SupportsBinaryReadWrite, data: bytes) -> int: ...

def binary_seek_roundtrip(file: _SupportsBinaryReadSeek) -> bytes:
    """
    Reads, seeks back to the start and reads again, to show `Seek` working on bytes.
    """

def binary_write(file: _SupportsBinaryWrite, data: bytes) -> int: ...

def filelike_fileno(obj: Any) -> int:
    """
    `pyo3-filelike` exposes the descriptor through `AsFd`, which cannot report failure.
    """

def filelike_read_all(obj: Any) -> bytes:
    """
    The `pyo3-filelike` equivalent of [`binary_read_all`]. Its `From` panics on a rejected file.
    """

def filelike_read_once(obj: Any) -> bytes:
    """
    A single fixed-size read through `PyBinaryFile`.
    """

def filelike_text_as_bytes(obj: Any) -> bytes:
    """
    `PyTextFile` implements `std::io::Read`, so a text object still reaches a bytes-oriented
    consumer, re-encoded as UTF-8. This is what that consumer receives.
    """

def filelike_text_read_all(obj: Any) -> str:
    """
    Whole-stream read through `PyTextFile`, for the benchmark.
    """

def filelike_write(obj: Any, data: bytes) -> int:
    """
    `PyBinaryFile` implements `Write` unconditionally, whatever the caller asked for.
    """

def legacy_fileno(obj: Any) -> int:
    """
    The untyped equivalent of [`binary_fileno`]. `pyo3-file` exposes this through `AsRawFd`,
    which cannot report failure, so it panics when `fileno()` raises.
    """

def legacy_read_all(obj: Any) -> bytes:
    """
    The untyped equivalent of [`binary_read_all`], to compare against.
    """

def legacy_read_all_text(obj: Any) -> str:
    """
    The untyped equivalent of [`text_read_all`]: it goes through `std::io::Read`, so the
    characters are encoded to UTF-8 by pyo3-file and decoded again here.
    """

def legacy_read_once(obj: Any) -> bytes:
    """
    A single fixed-size `pyo3-file` read.
    """

def legacy_write(obj: Any, data: bytes) -> int:
    """
    The untyped equivalent of [`binary_write`]. Writing non-UTF-8 bytes to a text object panics,
    because `pyo3-file` has to decode them to hand Python a `str`.
    """

def read_on_another_thread(file: _SupportsBinaryRead) -> int:
    """
    Reads on a thread of its own while this one releases the GIL; each read attaches for itself.
    """

def text_fileno(file: _SupportsTextFileno) -> int: ...

def text_read_all(file: _SupportsTextRead) -> str:
    """
    Reads the whole stream as text using bounded character reads.
    """

def text_read_chars(file: _SupportsTextRead, n: SupportsIndex) -> str:
    """
    Reads at most `n` **characters**, the unit Python counts a text read in.
    """

def text_read_write(file: _SupportsTextReadWrite, text: str) -> int: ...

def text_seek_roundtrip(file: _SupportsTextReadSeek, n: SupportsIndex) -> tuple[str, str]:
    """
    Uses `tell` to make a cookie and `seek_to` to come back to it.
    """

def text_write(file: _SupportsTextWrite, text: str) -> int: ...
