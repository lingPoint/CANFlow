#!/usr/bin/env python3
"""Draw canflow-rs.ico from the geometry of canflow/assets/logo-mark.svg.

Windows CI consumes the committed ICO. Re-run this only when the mark changes.
"""

from __future__ import annotations

import math
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "rust" / "crates" / "canflow-app" / "assets" / "canflow-rs.ico"

NAVY = (17, 29, 47, 255)
CYAN = (73, 199, 245, 255)
TEAL = (102, 225, 210, 255)


def arc_points(size: int) -> list[tuple[float, float]]:
    """Large left-hand arc from the logo mark: M190 65 a92 92 0 1 0 0 126."""
    scale = size / 256
    cx, cy, radius = 122.95 * scale, 128 * scale, 92 * scale
    start = (190 * scale, 65 * scale)
    end = (190 * scale, 191 * scale)
    a0 = math.atan2(start[1] - cy, start[0] - cx)
    a1 = math.atan2(end[1] - cy, end[0] - cx)
    # Sweep flag 0 and large-arc 1: the long way, through the left side.
    delta = a1 - a0
    if delta > 0:
        delta -= math.tau
    steps = max(64, size // 2)
    return [
        (
            cx + radius * math.cos(a0 + delta * i / steps),
            cy + radius * math.sin(a0 + delta * i / steps),
        )
        for i in range(steps + 1)
    ]


def stroke(pen: ImageDraw.ImageDraw, points: list[tuple[float, float]], color: tuple[int, int, int, int], width: int) -> None:
    radius = width / 2
    pen.line(points, fill=color, width=width, joint="curve")
    for x, y in (points[0], points[-1]):
        pen.ellipse((x - radius, y - radius, x + radius, y + radius), fill=color)


def draw(size: int) -> Image.Image:
    # Supersample so the thick strokes stay smooth after the ICO sizes are scaled down.
    scale_up = 4
    big = size * scale_up
    image = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    pen = ImageDraw.Draw(image)
    scale = big / 256
    pen.rounded_rectangle((0, 0, big - 1, big - 1), radius=58 * scale, fill=NAVY)
    stroke(pen, arc_points(big), CYAN, max(2, round(18 * scale)))
    wave = [(65, 128), (104, 128), (121, 92), (149, 164), (167, 128), (206, 128)]
    stroke(
        pen,
        [(x * scale, y * scale) for x, y in wave],
        TEAL,
        max(2, round(14 * scale)),
    )
    dot = 8 * scale
    for x, y in ((65, 128), (206, 128)):
        cx, cy = x * scale, y * scale
        pen.ellipse((cx - dot, cy - dot, cx + dot, cy + dot), fill=TEAL)
    return image.resize((size, size), Image.Resampling.LANCZOS)


def main() -> None:
    OUT.parent.mkdir(parents=True, exist_ok=True)
    master = draw(256)
    master.save(
        OUT,
        format="ICO",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    print(OUT)


if __name__ == "__main__":
    main()
