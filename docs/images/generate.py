# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy"]
# ///
"""Draw the README images. The curves are measured: an impulse goes through `ngboom render`.

cargo build --release && uv run docs/images/generate.py
"""

import math
import re
import struct
import subprocess
import tempfile
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RATE = 48_000
FRAMES = 65_536
CENTRES = [31.25 * 2**i for i in range(10)]
FONT = "ui-sans-serif, -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif"
THEMES = {
    "light": {"ink": "#1f2328", "soft": "#59636e", "grid": "#d1d9e0", "hot": "#c2410c"},
    "dark": {"ink": "#f0f6fc", "soft": "#9198a1", "grid": "#3d444d", "hot": "#fb923c"},
}
PANELS = ["bass", "vocal", "electronic", "late-night"]


def presets() -> dict[str, tuple[str, list[float]]]:
    source = (ROOT / "crates/ngboom-core/src/presets.rs").read_text()
    rows = re.findall(r'preset\("([^"]+)", "([^"]+)",\s*\[([^\]]+)\]\)', source)
    return {i: (name, [float(g) for g in gains.split(",")]) for i, name, gains in rows}


def measure(preset: str) -> tuple[np.ndarray, np.ndarray]:
    """Frequency response in dB of one preset."""
    impulse = np.zeros(FRAMES, dtype="<f4")
    impulse[FRAMES // 2] = 0.25
    data = impulse.tobytes()
    fmt = struct.pack("<HHIIHH", 3, 1, RATE, RATE * 4, 4, 32)
    body = b"WAVEfmt " + struct.pack("<I", len(fmt)) + fmt
    body += b"data" + struct.pack("<I", len(data)) + data
    with tempfile.TemporaryDirectory() as tmp:
        src, dst = Path(tmp, "in.wav"), Path(tmp, "out.wav")
        src.write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)
        command = [ROOT / "target/release/ngboom", "render", src, dst]
        command += ["--preset", preset, "--no-limiter"]
        subprocess.run(command, check=True, capture_output=True)
        out = np.frombuffer(dst.read_bytes()[-len(data) :], dtype="<f4")
    level = 20 * np.log10(np.abs(np.fft.rfft(out)) / 0.25 + 1e-12)
    return np.fft.rfftfreq(FRAMES, 1 / RATE), level


def svg(width: int, height: int, label: str, parts: list[str]) -> str:
    head = (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" '
        f'width="{width}" height="{height}" role="img" aria-label="{label}" '
        f'font-family="{FONT}">'
    )
    return "\n".join([head, *parts, "</svg>\n"])


def curve(freqs: np.ndarray, level: np.ndarray, x, y) -> str:
    points = np.geomspace(20, 20_000, 160)
    values = np.interp(points, freqs, level)
    return " ".join(f"{x(f):.1f},{y(v):.1f}" for f, v in zip(points, values))


def banner(c: dict[str, str], response) -> str:
    """The name beside 31 EQ sliders set to the Electronic preset."""
    freqs, level = response
    parts = [
        (
            f'<text x="8" y="128" font-size="104" font-weight="800" letter-spacing="-5" '
            f'fill="{c["ink"]}">Ngboom</text>'
        ),
        (
            f'<text x="14" y="176" font-size="24" fill="{c["soft"]}">'
            "Open-source system-wide audio enhancer</text>"
        ),
    ]
    for i in range(31):
        x = 520 + i * 14.6
        gain = float(np.interp(20 * 2 ** (i / 3), freqs, level))
        y = 104 - gain * 15
        parts.append(
            f'<path d="M{x:.1f} 24V184" stroke="{c["grid"]}" stroke-width="3" '
            'stroke-linecap="round"/>'
        )
        parts.append(
            f'<path d="M{x:.1f} 104V{y:.1f}" stroke="{c["hot"]}" stroke-width="3"/>'
        )
        parts.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="5.5" fill="{c["hot"]}"/>')
    return svg(980, 208, "Ngboom, open-source system-wide audio enhancer", parts)


def chart(c: dict[str, str], table, responses) -> str:
    """Slider settings against the measured response, one panel per preset."""
    parts = []
    width, height = 400, 150
    for n, preset in enumerate(PANELS):
        left, top = 52 + (n % 2) * 470, 44 + (n // 2) * 236
        name, gains = table[preset]

        def x(f, left=left):
            return left + width * math.log(f / 20) / math.log(1000)

        def y(v, top=top):
            return top + height * (6 - v) / 12

        parts.append(
            f'<text x="{left}" y="{top - 16}" font-size="17" font-weight="600" '
            f'fill="{c["ink"]}">{name}</text>'
        )
        for db in (6, 3, 0, -3, -6):
            stroke = c["soft"] if db == 0 else c["grid"]
            parts.append(
                f'<path d="M{left} {y(db):.1f}h{width}" stroke="{stroke}"/>'
                f'<text x="{left - 10}" y="{y(db) + 4.5:.1f}" font-size="13" '
                f'text-anchor="end" fill="{c["soft"]}">{db:+d}</text>'.replace(
                    ">+0<", ">0<"
                )
            )
        for f, tick in ((20, "20 Hz"), (200, "200"), (2000, "2k"), (20000, "20k")):
            parts.append(
                f'<text x="{x(f):.1f}" y="{top + height + 22}" font-size="13" '
                f'text-anchor="middle" fill="{c["soft"]}">{tick}</text>'
            )
        parts.append(
            f'<polyline points="{curve(*responses[preset], x, y)}" fill="none" '
            f'stroke="{c["hot"]}" stroke-width="2.5" stroke-linejoin="round"/>'
        )
        for f, g in zip(CENTRES, gains):
            parts.append(
                f'<circle cx="{x(f):.1f}" cy="{y(g):.1f}" r="4" fill="{c["ink"]}"/>'
            )
    label = "Measured frequency response of four presets passing through their slider settings"
    return svg(940, 476, label, parts)


def main() -> None:
    table = presets()
    responses = {p: measure(p) for p in PANELS}
    for p in PANELS:
        freqs, level = responses[p]
        errors = np.abs(np.interp(CENTRES, freqs, level) - table[p][1])
        print(f"{p}: at most {errors.max():.3f} dB from the sliders")
    for theme, colours in THEMES.items():
        (HERE / f"banner-{theme}.svg").write_text(
            banner(colours, responses["electronic"])
        )
        (HERE / f"response-{theme}.svg").write_text(chart(colours, table, responses))


if __name__ == "__main__":
    main()
