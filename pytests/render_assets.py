#!/usr/bin/env python3
"""Draw the README's images into assets/, the plots from frontier.json (stdlib only)."""

import json
import math
from collections.abc import Callable, Iterable
from html import escape
from pathlib import Path
from typing import NamedTuple, TypedDict

HERE = Path(__file__).resolve().parent
ASSETS = HERE.parent / "assets"
MIB = 1 << 20
SANS = "system-ui,-apple-system,'Segoe UI',Helvetica,Arial,sans-serif"
MONO = "ui-monospace,SFMono-Regular,Menlo,Consolas,'DejaVu Sans Mono',monospace"
WIDTH = 880


class Theme(NamedTuple):
    surface: str
    border: str
    ink: str
    muted: str
    grid: str
    axis: str
    crates: dict[str, str]


CRATES = ("pyo3-io", "pyo3-file", "pyo3-filelike")
# The series colors are checked for contrast and color blindness against each surface.
THEMES = {
    "light": Theme(
        *("#ffffff", "#d1d9e0", "#191919", "#59636e", "#e7e7e7", "#c2c2c2"),
        dict(zip(CRATES, ("#257de0", "#f47230", "#00b894"), strict=True)),
    ),
    "dark": Theme(
        *("#0d1117", "#3d444d", "#efefef", "#9ca3ab", "#262c34", "#474f58"),
        dict(zip(CRATES, ("#338ced", "#e76624", "#00a888"), strict=True)),
    ),
}


def text(
    x: float,
    y: float,
    content: str,
    fill: str,
    size: float = 12,
    anchor: str = "start",
    weight: int = 400,
    font: str = SANS,
) -> str:
    return (
        f'<text x="{x:g}" y="{y:g}" fill="{fill}" font-size="{size:g}" text-anchor="{anchor}" '
        f'font-weight="{weight}" font-family="{font}">{escape(content, quote=False)}</text>'
    )


def rect(x: float, y: float, w: float, h: float, fill: str, extra: str = "") -> str:
    return f'<rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}" rx="8" fill="{fill}" {extra}/>'


def svg(height: float, title: str, body: Iterable[str]) -> str:
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height:g}" '
        f'width="{WIDTH}" height="{height:g}" role="img">\n<title>{escape(title)}</title>\n'
        + "\n".join(body)
        + "\n</svg>\n"
    )


def card(height: float, theme: Theme) -> str:
    return rect(
        0.5, 0.5, WIDTH - 1, height - 1, theme.surface, f'stroke="{theme.border}" stroke-width="1"'
    )


class Row(TypedDict):
    workload: str
    crate: str
    size: int
    chunk: int
    wall_s: float
    cpu_s: float
    rss_bytes: float
    calls: float


class Panel(NamedTuple):
    title: str
    subtitle: str
    cost: Callable[[Row], float]
    y_ticks: tuple[int, ...]
    x_ticks: tuple[int, ...]
    x_range: tuple[float, float]
    # Which pyo3-io points are named, and where the name goes.
    labels: dict[int, str]


def throughput(row: Row) -> float:
    return row["size"] / MIB / row["wall_s"]


def cpu_ms(row: Row) -> float:
    return row["cpu_s"] * 1e3


def cpu_ms_per_mib(row: Row) -> float:
    return cpu_ms(row) / (row["size"] / MIB)


def rss_mib(row: Row) -> float:
    return row["rss_bytes"] / MIB


def rss_multiple(row: Row) -> float:
    return row["rss_bytes"] / row["size"]


def calls(row: Row) -> float:
    return row["calls"]


BULK_AXIS = ((10, 30, 100, 300, 1000), (4, 1100))
BULK_LABELS = {1: "below left", 4: "below", 16: "below", 64: "below", 256: "right"}
STREAM_AXIS = ((100, 200, 400, 800), (60, 1050))
# Per workload: the title, the legend, what the point labels mean, and the panels.
PLOTS: dict[str, tuple[str, dict[str, str], str, tuple[Panel, ...]]] = {
    "bulk": (
        "read_to_end: throughput against CPU, peak RAM and Python calls",
        {crate: crate for crate in CRATES},
        "Labels: file size in MiB",
        (
            Panel(
                "CPU",
                "ms per MiB read",
                cpu_ms_per_mib,
                (0, 1, 2, 3, 4, 5),
                *BULK_AXIS,
                BULK_LABELS,
            ),
            Panel(
                "Peak RAM",
                "multiple of the file size",
                rss_multiple,
                (0, 1, 2, 3, 4),
                *BULK_AXIS,
                BULK_LABELS,
            ),
            Panel(
                "Python calls",
                "read() calls per file",
                calls,
                (0, 10, 20, 30),
                *BULK_AXIS,
                BULK_LABELS,
            ),
        ),
    ),
    "stream": (
        "Streaming in chunks: throughput against peak RAM and CPU",
        {
            "pyo3-io": "pyo3-io read_bytes",
            "pyo3-file": "pyo3-file read",
            "pyo3-filelike": "pyo3-filelike read",
        },
        "Labels: chunk size in MiB",
        (
            Panel(
                "Peak RAM",
                "MiB",
                rss_mib,
                (0, 10, 20, 30, 40),
                *STREAM_AXIS,
                {1: "left", 4: "below", 8: "below", 16: "below"},
            ),
            Panel(
                "CPU",
                "ms for the whole 64 MiB file",
                cpu_ms,
                (0, 10, 20, 30, 40, 50),
                *STREAM_AXIS,
                dict.fromkeys((1, 2, 4, 8, 16), "below"),
            ),
        ),
    ),
}

# Offsets and text anchor of a point's label.
PLACES = {
    "below": (0, 19, "middle"),
    "right": (10, 4, "start"),
    "below left": (-7, 14, "end"),
    "left": (-13, 4, "end"),
}


def draw_panel(
    panel: Panel, data: list[Row], theme: Theme, left: float, top: float, w: float, h: float
) -> str:
    low, high = (math.log(limit) for limit in panel.x_range)

    def x(value: float) -> float:
        return left + (math.log(value) - low) / (high - low) * w

    def y(value: float) -> float:
        return top + h - value / panel.y_ticks[-1] * h

    out = [
        text(left - 24, top - 40, panel.title, theme.ink, 14, weight=600),
        text(left - 24, top - 22, panel.subtitle, theme.muted),
    ]
    for tick in panel.y_ticks:
        color = theme.grid if tick else theme.axis
        line = f"M{left:g} {y(tick):.1f}H{left + w:g}"
        out.append(f'<path d="{line}" stroke="{color}" stroke-width="1"/>')
        out.append(text(left - 6, y(tick) + 4, str(tick), theme.muted, anchor="end"))
    for tick in panel.x_ticks:
        out.append(text(x(tick), top + h + 18, str(tick), theme.muted, anchor="middle"))
    out.append(text(left + w / 2, top + h + 36, "MiB/s", theme.muted, anchor="middle"))
    out.append(text(left + w, top + h - 8, "better ↘", theme.muted, anchor="end"))

    # The two other crates nearly coincide: a ring around a dot keeps both visible.
    for crate in ("pyo3-filelike", "pyo3-file", "pyo3-io"):
        color = theme.crates[crate]
        rows = [row for row in data if row["crate"] == crate]
        points = [(x(throughput(row)), y(panel.cost(row))) for row in rows]
        path = "L".join(f"{px:.1f} {py:.1f}" for px, py in points)
        out.append(
            f'<path d="M{path}" fill="none" stroke="{color}" stroke-width="2" '
            'stroke-linejoin="round" stroke-linecap="round"/>'
        )
        for px, py in points:
            out.append(marker(crate, px, py, theme))
        if crate == "pyo3-io":
            for row, (px, py) in zip(rows, points, strict=True):
                size = (row["chunk"] or row["size"]) // MIB
                if size in panel.labels:
                    dx, dy, anchor = PLACES[panel.labels[size]]
                    out.append(text(px + dx, py + dy, str(size), theme.ink, 11, anchor, weight=600))
    return "\n".join(out)


def marker(crate: str, x: float, y: float, theme: Theme) -> str:
    color = theme.crates[crate]
    if crate == "pyo3-filelike":
        style = f'r="7" fill="{theme.surface}" stroke="{color}" stroke-width="2"'
    else:
        radius = 4 if crate == "pyo3-file" else 5
        style = f'r="{radius}" fill="{color}" stroke="{theme.surface}" stroke-width="1.5"'
    return f'<circle cx="{x:.1f}" cy="{y:.1f}" {style}/>'


def legend(theme: Theme, y: float, names: dict[str, str]) -> str:
    out: list[str] = []
    x = 32.0
    for crate, name in names.items():
        out.append(marker(crate, x, y - 4, theme))
        out.append(text(x + 13, y, name, theme.ink, 13, weight=600 if crate == "pyo3-io" else 400))
        x += 44 + 7.4 * len(name)
    return "\n".join(out)


def plot(results: dict[str, list[Row]], workload: str, theme: Theme) -> str:
    title, names, note, panels = PLOTS[workload]
    rows = [row for row in results["rows"] if row["workload"] == workload]
    height = 356
    step = (WIDTH - 16) / len(panels)
    body = [card(height, theme), legend(theme, 34, names)]
    body.append(text(WIDTH - 24, 34, note, theme.muted, 13, "end"))
    for index, panel in enumerate(panels):
        body.append(draw_panel(panel, rows, theme, 46 + index * step, 108, step - 52, 196))
    return svg(height, title, body)


def name_diagram(theme: Theme) -> str:
    blue, orange, _ = theme.crates.values()
    # (caption, color, alternatives, width)
    parts = [
        ("always", theme.axis, ("Py",), 72),
        ("pick one", blue, ("Binary", "Text"), 112),
        ("pick one or more, in this order", orange, ("Read", "Write", "Seek", "Fileno"), 112),
    ]
    height = 150
    body = [card(height, theme)]
    x = 32.0
    for index, (caption, color, words, width) in enumerate(parts):
        if index:
            body.append(text(x + 10, 81, "+", theme.muted, 20, "middle"))
            x += 28
        body.append(text(x, 42, caption, theme.muted, 13))
        for word in words:
            outline = f'fill-opacity="0.14" stroke="{color}" stroke-width="1.5"'
            body.append(rect(x, 54, width - 8, 40, color, outline))
            middle = x + (width - 8) / 2
            body.append(text(middle, 80, word, theme.ink, 16, "middle", 600, MONO))
            x += width
        x -= 8
    examples = "PyBinaryRead · PyTextReadSeek · PyBinaryReadWriteSeek"
    body.append(text(32, 128, examples, theme.muted, 13, font=MONO))
    return svg(height, "How the type names are built", body)


def banner() -> str:
    """One version for both modes: it brings its own dark background."""
    height = 340
    ink, muted = "#f3f6fb", "#a9b6cc"
    blue, orange, green, red = "#6db3f8", "#ff9a5c", "#4fd1a5", "#ff7b7b"
    lanes = [
        ('open("data.bin", "rb")', "PyBinaryRead", "std::io::Read", True),
        ("sys.stdout", "PyTextWrite", "write_str(&str)", True),
        ('open("notes.txt")', "PyBinaryRead", "TypeError, up front", False),
    ]
    body = [
        "<defs>",
        (
            '<radialGradient id="l" cx="0" cy="0" r="1"><stop stop-color="#2f6fb3" stop-opacity=".55"/>'
            '<stop offset="1" stop-color="#2f6fb3" stop-opacity="0"/></radialGradient>'
        ),
        (
            '<radialGradient id="r" cx="1" cy="1" r="1"><stop stop-color="#c5521f" stop-opacity=".5"/>'
            '<stop offset="1" stop-color="#c5521f" stop-opacity="0"/></radialGradient>'
        ),
        "</defs>",
        f'<rect width="{WIDTH}" height="{height}" rx="16" fill="#0e1628"/>',
        f'<rect width="{WIDTH}" height="{height}" rx="16" fill="url(#l)"/>',
        f'<rect width="{WIDTH}" height="{height}" rx="16" fill="url(#r)"/>',
        (
            f'<text x="40" y="76" font-size="54" font-weight="800" font-family="{SANS}" fill="{ink}">'
            f'<tspan fill="{blue}">pyo3</tspan>-<tspan fill="{orange}">io</tspan></text>'
        ),
        text(40, 110, "Python file objects in. Typed Rust readers and writers out.", muted, 18),
    ]
    columns = ((40, 236, "Python passes", blue), (342, 196, "Your signature", ink))
    for x, _, heading, _ in (*columns, (604, 236, "You get", orange)):
        body.append(text(x, 154, heading, muted, 13, weight=600))
    for index, (source, name, result, accepted) in enumerate(lanes):
        y = 166 + index * 52
        middle = y + 20
        status = green if accepted else red
        dash = "" if accepted else 'stroke-dasharray="5 5"'
        result_color = orange if accepted else red
        chips = ((40, 236, source, blue), (342, 196, name, ink), (604, 236, result, result_color))
        for x, width, content, color in chips:
            body.append(
                rect(
                    x,
                    y,
                    width,
                    40,
                    color,
                    f'fill-opacity=".1" stroke="{color}" stroke-opacity=".6"',
                )
            )
            body.append(text(x + width / 2, y + 25, content, ink, 15, "middle", font=MONO))
        body.append(
            f'<path d="M282 {middle}H330M544 {middle}H592" stroke="{status}" '
            f'stroke-width="2" {dash}/>'
        )
        for tip in (336, 598):
            body.append(f'<path d="M{tip} {middle}l-9 -5v10z" fill="{status}"/>')
        # Drawn, not typed: fonts disagree about check marks.
        mark = "m-5 0l4 4l7 -8" if accepted else "m-4 -4l8 8m0 -8l-8 8"
        body.append(f'<circle cx="568" cy="{middle}" r="11" fill="{status}"/>')
        body.append(
            f'<path d="M568 {middle}{mark}" fill="none" stroke="#0e1628" stroke-width="2.4" '
            'stroke-linecap="round" stroke-linejoin="round"/>'
        )
    return svg(height, "pyo3-io: Python file objects in, typed Rust readers and writers out", body)


def main() -> None:
    results = json.loads((HERE / "frontier.json").read_text())
    ASSETS.mkdir(exist_ok=True)
    images = {"banner.svg": banner()}
    for name, theme in THEMES.items():
        images[f"read-to-end-{name}.svg"] = plot(results, "bulk", theme)
        images[f"streaming-{name}.svg"] = plot(results, "stream", theme)
        images[f"names-{name}.svg"] = name_diagram(theme)
    for name, content in images.items():
        (ASSETS / name).write_text(content, encoding="utf-8")


if __name__ == "__main__":
    main()
