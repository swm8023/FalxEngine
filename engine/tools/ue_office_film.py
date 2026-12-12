"""Matched 36 mm sensor camera moves for the College Office look study.

Metres in Falx coordinates. Pass a frame rate to sample the same move for
offline and real-time renders. The framing assumes a 2:1 delivery aspect.
"""

import json
import math
from pathlib import Path

# Name, duration, focal length, aperture, endpoints (eye, aim, focus in m).
SHOTS = (
    (
        "porcelain",
        3.5,
        46,
        3.1,
        ((-4.55, 1.12, 3.74), (-5.98, 0.99, 4.89), 1.72),
        ((-5.12, 1.18, 3.39), (-6.68, 0.978, 4.795), 1.91),
    ),
    (
        "bindings",
        3.25,
        50,
        3.2,
        ((-6.37, 1.15, 3.19), (-7.71, 1.079, 4.884), 2.05),
        ((-6.99, 1.285, 3.05), (-8.052, 1.25, 4.79), 2.12),
    ),
    (
        "lamplight",
        3.75,
        38,
        2.65,
        ((-7.225, 1.156, 8.67), (-10.17, 1.257, 7.07), 2.99),
        ((-7.61, 1.376, 7.94), (-10.075, 1.305, 6.81), 2.36),
    ),
    (
        "hearth",
        4.0,
        29,
        3.6,
        ((-5.427, 1.17, 8.68), (-7.71, 0.88, 12.22), 3.8),
        ((-5.757, 1.094, 9.24), (-7.855, 0.813, 12.36), 4.9),
    ),
    (
        "room",
        4.5,
        22.0,
        4.8,
        ((-4.475, 1.4, 3.351), (-8.813, 1.73, 8.475), 5.1),
        ((-3.90, 1.646, 2.714), (-8.405, 1.766, 8.52), 6.5),
    ),
)


def track(fps=24):
    for name, seconds, lens, aperture, start, end in SHOTS:
        count = round(seconds * fps)
        for i in range(count):
            t = i / (count - 1)
            progress = t - 0.38 * math.sin(math.tau * t) / math.tau

            def mix(a, b, fraction=progress):
                return a + (b - a) * fraction

            eye, target = [[mix(x, y) for x, y in zip(a, b)] for a, b in zip(start[:2], end[:2])]
            # Shallow sideways arc, with zero offset at either end.
            eye[0] += 0.055 * math.sin(math.pi * t)
            eye[1] += 0.021 * math.sin(math.pi * t)
            eye[2] -= 0.029 * math.sin(math.pi * t)
            yield {
                "shot": name,
                "cut": i == 0,
                "eye": eye,
                "look_at": target,
                "fov_y": 2 * math.atan(9 / lens),
                "lens": lens,
                "focus": mix(start[2], end[2]),
                "f": aperture,
                "near": 0.04,
                "far": 200.0,
                "dt": 1 / fps,
            }


def frames(fps=24):
    return [dict(c, frame=round(i * 24 / fps) + 1) for i, c in enumerate(track(fps))]


if __name__ == "__main__":
    path = Path(__file__).resolve().parents[2] / "build" / "office-film"
    path.mkdir(exist_ok=True, parents=True)
    (path / "track.json").write_text(json.dumps(frames(), indent=2), encoding="utf-8")
