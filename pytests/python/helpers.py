"""Duck-typed objects: nothing here inherits from `io`, so only structure decides."""


class DuckBinaryReader:
    """`read(n) -> bytes`, and nothing else."""

    def __init__(self, data: bytes) -> None:
        self.data = data
        self.calls = 0

    def read(self, size: int = -1, /) -> bytes:
        self.calls += 1
        if size < 0:
            chunk, self.data = self.data, b""
        else:
            chunk, self.data = self.data[:size], self.data[size:]
        return chunk


class DuckTextReader:
    """`read(n) -> str`, and nothing else."""

    def __init__(self, text: str) -> None:
        self.text = text
        self.calls = 0

    def read(self, size: int = -1, /) -> str:
        self.calls += 1
        if size < 0:
            chunk, self.text = self.text, ""
        else:
            chunk, self.text = self.text[:size], self.text[size:]
        return chunk


class DuckBinaryWriter:
    limit: int | None = None

    def __init__(self) -> None:
        self.chunks: list[bytes] = []
        self.flushes = 0

    def write(self, data: object, /) -> int:
        if not isinstance(data, bytes):
            raise TypeError(f"expected bytes, got {type(data).__name__}")
        self.chunks.append(data[: self.limit])
        return len(self.chunks[-1])

    def flush(self) -> None:
        self.flushes += 1

    @property
    def value(self) -> bytes:
        return b"".join(self.chunks)


class DuckTextWriter:
    limit: int | None = None

    def __init__(self) -> None:
        self.chunks: list[str] = []
        self.flushes = 0

    def write(self, data: object, /) -> int:
        if not isinstance(data, str):
            raise TypeError(f"expected str, got {type(data).__name__}")
        self.chunks.append(data[: self.limit])
        return len(self.chunks[-1])

    def flush(self) -> None:
        self.flushes += 1

    @property
    def value(self) -> str:
        return "".join(self.chunks)


class Overreader:
    """Ignores the requested size and returns more than it was asked for."""

    def read(self, size: int, /) -> bytes:
        return b"x" * (size + 10) if size else b""


class PartialWriter(DuckBinaryWriter):
    """Accepts at most 3 bytes per call, like a real short write."""

    limit = 3


class PartialTextWriter(DuckTextWriter):
    """Accepts at most 3 characters per call."""

    limit = 3


class LiesAboutWrite:
    """Claims to have written more than it was given."""

    def write(self, data: bytes, /) -> int:
        return len(data) + 5

    def flush(self) -> None:
        pass
