#!/usr/bin/env python3
"""Adapter benchmarks, each gated on an untimed correctness check (stdlib only)."""

import argparse
import gc
import io
import json
import platform
import statistics
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, BinaryIO

IMPLEMENTATIONS: tuple[str, ...] = ("typed-detached", "typed-bound", "legacy", "filelike")
RANGE_READS = ("read_bytes", "read_exact", "legacy-exact", "filelike-exact")
TYPED: tuple[str, ...] = IMPLEMENTATIONS[:2]
# pyo3-filelike has no text writer.
TEXT_WRITERS: tuple[str, ...] = IMPLEMENTATIONS[:3]

# A benchmark step: resetting, running, or checking. Results are discarded.
Step = Callable[[], object]


def positive(value: str) -> int:
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return number


def check_equal(actual: object, expected: object) -> None:
    if actual != expected:
        raise ValueError("incorrect result (excluded from timing)")


def report(
    label: str,
    cases: dict[str, tuple[Step, Step, Step]],
    args: argparse.Namespace,
    divisor: float = 1,
    clock: Callable[[], int] = time.perf_counter_ns,
) -> None:
    """Cases are (reset, call, check); only call is timed. Reports the median of repeat means,
    rotating implementation order between repeats."""
    if getattr(args, "filter", None) and args.filter not in label:
        return
    samples: dict[str, list[float]] = {}
    active: dict[str, tuple[Step, Step]] = {}
    for name, (reset, call, check) in cases.items():
        try:
            reset()
            check()
            for _ in range(args.warmup):
                reset()
                call()
        except BaseException as error:
            # PyO3's PanicException is a BaseException; preserve interrupts.
            if isinstance(error, (KeyboardInterrupt, SystemExit, GeneratorExit)):
                raise
            detail = str(error).splitlines()
            print(
                f"{label:<48} {name:<16} UNSUPPORTED/BROKEN: "
                f"{type(error).__name__}: {detail[0] if detail else ''}"
            )
            continue
        active[name] = (reset, call)
        samples[name] = []
    names = list(active)
    for repeat in range(args.repeats):
        offset = repeat % len(names) if names else 0
        for name in names[offset:] + names[:offset]:
            reset, call = active[name]
            gc.collect()
            elapsed = 0
            for _ in range(args.iterations):
                reset()
                start = clock()
                call()
                elapsed += clock() - start
            samples[name].append(elapsed / args.iterations / divisor / 1000)
    for name, values in samples.items():
        print(
            f"{label:<48} {name:<16} {statistics.median(values):10.3f} us "
            f"[{min(values):.3f}, {max(values):.3f}]"
        )


def construct_cases(
    ext: Any, stream: BinaryIO | io.RawIOBase, constructors: int
) -> dict[str, tuple[Step, Step, Step]]:
    def case(name: str) -> tuple[Step, Step, Step]:
        return (
            lambda: None,
            lambda: ext.bench_construct(stream, name, constructors),
            lambda: ext.bench_construct(stream, name, 1),
        )

    return {name: case(name) for name in (*IMPLEMENTATIONS, "legacy-checked")}


def binary_cases(
    ext: Any,
    stream: BinaryIO | io.RawIOBase,
    data: bytes,
    chunk: int,
    names: tuple[str, ...] = IMPLEMENTATIONS,
) -> dict[str, tuple[Step, Step, Step]]:
    def case(name: str) -> tuple[Step, Step, Step]:
        return (
            lambda: stream.seek(0),
            lambda: ext.bench_read(stream, name, chunk, False),
            lambda: check_equal(ext.bench_read(stream, name, chunk, True), (len(data), data)),
        )

    return {name: case(name) for name in names}


def text_read_cases(
    ext: Any, stream: io.StringIO, text: str, chunk: int
) -> dict[str, tuple[Step, Step, Step]]:
    expected = (len(text.encode()), text)

    def case(name: str) -> tuple[Step, Step, Step]:
        return (
            lambda: stream.seek(0),
            lambda: ext.bench_text_read(stream, name, chunk, False),
            lambda: check_equal(ext.bench_text_read(stream, name, chunk, True), expected),
        )

    return {name: case(name) for name in (IMPLEMENTATIONS if chunk == 0 else TYPED)}


def write_cases(
    ext: Any, stream: BinaryIO, block: bytes, count: int, flush: bool
) -> dict[str, tuple[Step, Step, Step]]:
    def reset() -> None:
        stream.seek(0)
        stream.truncate()

    def check(name: str) -> None:
        check_equal(ext.bench_write(stream, name, block, count, flush), len(block) * count)
        stream.seek(0)
        check_equal(stream.read(), block * count)

    def case(name: str) -> tuple[Step, Step, Step]:
        return (
            reset,
            lambda: ext.bench_write(stream, name, block, count, flush),
            lambda: check(name),
        )

    return {name: case(name) for name in IMPLEMENTATIONS}


def text_write_cases(ext: Any, block: str, count: int) -> dict[str, tuple[Step, Step, Step]]:
    # A fresh StringIO per reset: getvalue() in the untimed check would otherwise switch a reused
    # one out of its append mode, and every timed write after it would pay for StringIO's slower
    # path instead of the adapter's.
    stream = [io.StringIO()]

    def reset() -> None:
        stream[0] = io.StringIO()

    def check(name: str) -> None:
        check_equal(
            ext.bench_text_write(stream[0], name, block, count, False), len(block.encode()) * count
        )
        check_equal(stream[0].getvalue(), block * count)

    def case(name: str) -> tuple[Step, Step, Step]:
        return (
            reset,
            lambda: ext.bench_text_write(stream[0], name, block, count, False),
            lambda: check(name),
        )

    return {name: case(name) for name in TEXT_WRITERS}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=("release", "debug"), default="release")
    parser.add_argument("--quick", action="store_true", help="small CI/smoke workload")
    parser.add_argument(
        "--ranges",
        action="store_true",
        help="CPU time and memory for one range: read_bytes vs read_exact (also via pyo3-file/filelike)",
    )
    parser.add_argument(
        "--memory", action="store_true", help="fresh-process peak RSS for binary bulk reads"
    )
    parser.add_argument("--repeats", type=positive, help="repeat means (default 5)")
    parser.add_argument("--iterations", type=positive, help="calls per repeat (default 10)")
    parser.add_argument("--warmup", type=positive, default=2)
    parser.add_argument(
        "--size", type=positive, help="binary bytes / text characters (default 1 Mi)"
    )
    parser.add_argument("--chunks", type=positive, nargs="+", help="binary chunk sizes")
    parser.add_argument("--constructors", type=positive, help="constructions per batch")
    parser.add_argument("--filter", help="only run workloads whose label contains this text")
    args = parser.parse_args()
    args.repeats = args.repeats or (2 if args.quick else 5)
    args.iterations = args.iterations or (2 if args.quick else 10)
    size: int = args.size or (16384 if args.quick else 1048576)
    chunks: list[int] = args.chunks or ([64, 4096] if args.quick else [64, 4096, 65536])
    constructors: int = args.constructors or (100 if args.quick else 2000)
    sys.path.insert(0, str(Path(__file__).resolve().parent / "python"))
    from _extension import install

    extension_path = install(args.profile)
    import pyo3_io_tests as ext

    print(f"Python {sys.version.split()[0]} / {platform.platform()}")
    print(f"extension={extension_path}; profile={args.profile}")
    print(
        f"repeats={args.repeats}, iterations={args.iterations}, warmup={args.warmup}, "
        f"size={size}, chunks={chunks}, constructor batch={constructors}"
    )
    if args.profile != "release":
        print("DEBUG BUILD: not representative.")
    print("Median repeat mean [min, max] in microseconds per operation, each I/O row including")
    print("one adapter construction. legacy-checked is pyo3-file's py_with_requirements.\n")

    data: bytes = (bytes(range(256)) * ((size + 255) // 256))[:size]
    if args.ranges:
        print("Process CPU time for one requested range, excluding seek and verification.")
        # CPython can share the backing bytes only when reading the entire BytesIO.
        with tempfile.TemporaryFile("w+b", buffering=0) as raw:
            raw.write(data)
            from _readinto_only import ReadintoOnly

            sources: dict[str, BinaryIO | io.RawIOBase] = {
                "BytesIO": io.BytesIO(data),
                "BytesIO-slice": io.BytesIO(data + b"x"),
                "raw-file": raw,
                "readinto-only": ReadintoOnly(raw.fileno()),
            }
            for source, reader in sources.items():
                report(
                    f"{source} range {size}B",
                    binary_cases(ext, reader, data, size, RANGE_READS),
                    args,
                    clock=time.process_time_ns,
                )
        report_memory(args, size, tuple(sources), RANGE_READS)
        return

    from _readinto_only import ReadintoOnly

    def read_reports(source: str, stream: BinaryIO | io.RawIOBase) -> None:
        report(
            f"{source} construction (read capability)",
            construct_cases(ext, stream, constructors),
            args,
            divisor=constructors,
        )
        for chunk in [0, *chunks]:
            report(
                f"{source} read {size}B chunk={chunk or 'all'}",
                binary_cases(ext, stream, data, chunk),
                args,
            )

    with io.BytesIO(data) as memory, tempfile.TemporaryFile("w+b") as disk:
        disk.write(data)
        disk.flush()
        for source, stream in (("BytesIO", memory), ("temporary-file", disk)):
            read_reports(source, stream)
            for chunk in [size, *chunks]:
                block = data[: min(chunk, size)]
                count = max(1, size // len(block))
                for flush in (False, True):
                    report(
                        f"{source} write {len(block)}B x {count} flush={int(flush)}",
                        write_cases(ext, stream, block, count, flush),
                        args,
                    )
    # A RawIOBase subclass with only readinto, over an unbuffered file; it cannot write.
    with tempfile.TemporaryFile("w+b", buffering=0) as raw:
        raw.write(data)
        read_reports("readinto-only", ReadintoOnly(raw.fileno()))
    for kind, pattern in (("ASCII", "hello world\n"), ("Unicode", "héλ🙂\n")):
        text = (pattern * ((size + len(pattern) - 1) // len(pattern)))[:size]
        encoded = len(text.encode())
        with io.StringIO(text) as text_stream:
            for chunk in [0, *chunks]:
                report(
                    f"{kind} text read {len(text)}ch/{encoded}B chunk={chunk or 'all'}",
                    text_read_cases(ext, text_stream, text, chunk),
                    args,
                )
        for chunk in [size, *chunks]:
            text_block = text[: min(chunk, size)]
            count = max(1, size // len(text_block))
            report(
                f"{kind} text write {len(text_block)}ch x {count}",
                text_write_cases(ext, text_block, count),
                args,
            )
    report_memory(args, size, ("BytesIO", "temporary-file"), IMPLEMENTATIONS)


def report_memory(
    args: argparse.Namespace, size: int, sources: tuple[str, ...], names: tuple[str, ...]
) -> None:
    if args.memory:
        print("\nBinary bulk-read peak process RSS, one fresh process per case.")
        for source in sources:
            for name in names:
                result = subprocess.run(
                    [
                        sys.executable,
                        str(Path(__file__).with_name("memory.py")),
                        "--profile",
                        args.profile,
                        "--size",
                        str(size),
                        "--source",
                        source,
                        "--implementation",
                        name,
                    ],
                    capture_output=True,
                    text=True,
                    check=True,
                )
                report_data = json.loads(result.stdout)
                if "unavailable" in report_data:
                    print(f"{source} {name}: {report_data['unavailable']}")
                else:
                    before = report_data["before_peak_bytes"] / (1 << 20)
                    after = report_data["after_peak_bytes"] / (1 << 20)
                    print(f"{source:<20} {name:<16} before={before:.2f} MiB peak={after:.2f} MiB")


if __name__ == "__main__":
    main()
