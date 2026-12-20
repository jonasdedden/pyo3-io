"""One fresh-process binary bulk-read RSS measurement for bench.py --memory."""

import argparse
import io
import json
import sys
import tempfile
from pathlib import Path
from typing import IO


def peak_rss() -> int:
    """Return the measured process high-water RSS in bytes, not allocator usage."""
    if sys.platform == "linux":
        # getrusage can retain a parent's pre-exec high-water mark. VmHWM belongs to
        # this executable's address space, so a large benchmark driver does not set
        # an artificial floor on every fresh measurement process.
        for line in Path("/proc/self/status").read_text().splitlines():
            if line.startswith("VmHWM:"):
                _, count, unit = line.split()
                if unit != "kB":
                    raise RuntimeError(f"unexpected VmHWM unit: {unit}")
                return int(count) * 1024
        raise RuntimeError("VmHWM is unavailable")
    import resource

    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=("debug", "release"), default="release")
    parser.add_argument("--size", type=int, required=True)
    parser.add_argument(
        "--source",
        choices=("BytesIO", "BytesIO-slice", "temporary-file", "raw-file", "readinto-only"),
        required=True,
    )
    ranges = ("read_bytes", "read_exact", "legacy-exact", "filelike-exact")
    parser.add_argument(
        "--implementation",
        choices=("typed-detached", "typed-bound", "legacy", "filelike", *ranges),
        required=True,
    )
    args = parser.parse_args()
    if args.size <= 0:
        parser.error("size must be positive")
    # macOS reports ru_maxrss in bytes. Do not guess metrics/units on other platforms.
    if sys.platform not in ("linux", "darwin"):
        print(json.dumps({"unavailable": "peak RSS measurement supports Linux and macOS"}))
        return
    sys.path.insert(0, str(Path(__file__).resolve().parent / "python"))
    from _extension import install

    install(args.profile)
    import pyo3_io_tests as ext

    stream: IO[bytes]
    if args.source in ("BytesIO", "BytesIO-slice"):
        stream = io.BytesIO(b"x" * (args.size + int(args.source == "BytesIO-slice")))
    else:
        buffering = 0 if args.source in ("raw-file", "readinto-only") else -1
        stream = tempfile.TemporaryFile("w+b", buffering=buffering)  # noqa: SIM115 - closed below
        # Do not retain a whole Python input allocation for the real-file case.
        block = b"x" * min(args.size, 65536)
        remaining = args.size
        while remaining:
            remaining -= stream.write(block[:remaining])
        stream.flush()
        stream.seek(0)
    from _readinto_only import ReadintoOnly

    reader = ReadintoOnly(stream.fileno()) if args.source == "readinto-only" else stream
    with stream:
        chunk = args.size if args.implementation in ranges else 0
        before = peak_rss()
        count, data = ext.bench_read(reader, args.implementation, chunk, False)
        if count != args.size or data is not None:
            raise RuntimeError("incorrect benchmark result")
        after = peak_rss()
    print(json.dumps({"before_peak_bytes": before, "after_peak_bytes": after}))


if __name__ == "__main__":
    main()
