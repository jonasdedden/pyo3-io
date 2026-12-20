"""A `RawIOBase` subclass implementing only `readinto`, as the `io` docs recommend."""

from __future__ import annotations

import io
import os
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from _typeshed import WriteableBuffer


class ReadintoOnly(io.RawIOBase):
    """Reads `fd` with `os.readv`; `read` is the inherited `RawIOBase.read`."""

    def __init__(self, fd: int) -> None:
        self.fd = fd

    def readable(self) -> bool:
        return True

    def seekable(self) -> bool:
        return True

    def readinto(self, buffer: WriteableBuffer, /) -> int:
        return os.readv(self.fd, [buffer])

    def seek(self, offset: int, whence: int = 0, /) -> int:
        return os.lseek(self.fd, offset, whence)
