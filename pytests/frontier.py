#!/usr/bin/env python3
"""Measure what the README's performance plots show, and save it to frontier.json.

Takes about a minute. Then draw the plots with render_assets.py; git ignores frontier.json.

The source is a simulated remote file: every `read` call sleeps for one round trip, then copies
its bytes out of memory. Each sample is a fresh process, because peak RSS never goes back down.
"""

import argparse
import json
import platform
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
RESULTS = HERE / "frontier.json"
MIB = 1 << 20

BULK = {"pyo3-io": "typed-bound", "pyo3-file": "legacy", "pyo3-filelike": "filelike"}
STREAM = {**BULK, "pyo3-io": "read_bytes-stream"}
BULK_SIZES = tuple(n * MIB for n in (1, 4, 16, 64, 256))
STREAM_SIZE = 64 * MIB
STREAM_CHUNKS = tuple(n * MIB for n in (1, 2, 4, 8, 16))


class RemoteFile:
    """Not an `io` class and without a `raw`, so no adapter can take it for a local file."""

    def __init__(self, data: bytes, round_trip: float) -> None:
        self.data = memoryview(data)
        self.round_trip = round_trip
        self.position = 0
        self.calls = 0

    def read(self, size: int = -1, /) -> bytes:
        self.calls += 1
        time.sleep(self.round_trip)
        end = len(self.data) if size < 0 else self.position + size
        chunk = bytes(self.data[self.position : end])
        self.position += len(chunk)
        return chunk


def sample(implementation: str, size: int, chunk: int, round_trip: float) -> dict[str, float]:
    """Runs in its own process."""
    sys.path.insert(0, str(HERE / "python"))
    from _extension import install
    from memory import peak_rss

    install("release")
    import pyo3_io_tests as ext

    # Import and caching costs belong to neither the adapter nor the measurement.
    ext.bench_read(RemoteFile(b"x" * 1024, 0), implementation, min(chunk, 1024), False)
    source = RemoteFile(b"x" * size, round_trip)
    rss = peak_rss()
    cpu, wall = time.process_time(), time.perf_counter()
    count, _ = ext.bench_read(source, implementation, chunk, False)
    wall, cpu = time.perf_counter() - wall, time.process_time() - cpu
    if count != size:
        raise RuntimeError("incorrect benchmark result")
    return {"wall_s": wall, "cpu_s": cpu, "rss_bytes": peak_rss() - rss, "calls": source.calls}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--round-trip", type=float, default=0.01, help="seconds per read call")
    parser.add_argument("--output", type=Path, default=RESULTS)
    parser.add_argument("--one", nargs=3, metavar=("IMPLEMENTATION", "SIZE", "CHUNK"))
    args = parser.parse_args()
    if args.one:
        implementation, size, chunk = args.one
        print(json.dumps(sample(implementation, int(size), int(chunk), args.round_trip)))
        return

    cases = [("bulk", crate, name, n, 0) for n in BULK_SIZES for crate, name in BULK.items()] + [
        ("stream", crate, name, STREAM_SIZE, n)
        for n in STREAM_CHUNKS
        for crate, name in STREAM.items()
    ]
    samples: dict[tuple[str, str, str, int, int], list[dict[str, float]]] = {c: [] for c in cases}
    # Whole passes over all cases, so that drift on the machine hits every crate alike.
    for _ in range(args.samples):
        for case in cases:
            command = [sys.executable, __file__, "--round-trip", str(args.round_trip), "--one"]
            output = subprocess.check_output([*command, *map(str, case[2:])], text=True)
            samples[case].append(json.loads(output))
    rows: list[dict[str, str | float]] = []
    for (workload, crate, _, size, chunk), runs in samples.items():
        median = {key: statistics.median(run[key] for run in runs) for key in runs[0]}
        rows.append({"workload": workload, "crate": crate, "size": size, "chunk": chunk, **median})
        print(
            f"{workload:<7} {crate:<14} size={size // MIB:>3} MiB chunk={chunk // MIB:>2} MiB  "
            f"wall={median['wall_s'] * 1e3:7.1f} ms  cpu={median['cpu_s'] * 1e3:6.1f} ms  "
            f"rss=+{median['rss_bytes'] / MIB:6.1f} MiB  calls={median['calls']:.0f}"
        )
    machine = f"CPython {platform.python_version()}, {platform.system()} {platform.machine()}"
    result = {
        "machine": machine,
        "round_trip_s": args.round_trip,
        "samples": args.samples,
        "rows": rows,
    }
    args.output.write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    main()
