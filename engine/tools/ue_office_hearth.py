"""One periodic heat field for the path-traced reference and Falx.

The offline renderer reads a VDB. The real-time renderer uses five emission
slices integrated from the same data and depth-tested against the firewood.
The flame colour is a function of local heat, not a baked camera view.
"""

import itertools
import math
from concurrent.futures import ThreadPoolExecutor

import numpy as np
from PIL import Image
from ue_import_office import fields, uid
from ue_office_mesh import combine, glb, sheet

N = 64
SCALE = 116
RADIANCE = [8.0, 5.0, 0.8]


def flames(frame, res=116):
    # Advect turbulence with the rising plume. Time is circular at the loop.
    t = 2 * math.pi * frame / N
    nz = round(1.12 * res)
    nx = round(1.60 * res)
    ny = round(0.66 * res)
    x, y, h = [
        q.astype(np.float32)
        for q in np.ogrid[-0.8 : 0.8 : nx * 1j, -0.33 : 0.33 : ny * 1j, 0 : 1.12 : nz * 1j]
    ]
    sin = np.sin
    cos = np.cos

    def noise(x, y, z):
        # Rotated waves with incommensurate spatial frequencies.
        return (
            0.55 * sin(x * 0.77 + y * 0.39 + z * 0.63)
            + 0.46 * cos(x * -0.52 + y * 0.81 - z * 0.36)
            + 0.32 * sin(x * 0.37 + y * 0.93 - z * 0.16)
            + 0.29 * cos(x * 0.81 - y * 0.65 - z * 0.29)
        )

    a = noise(11 * x + t * 2, 15 * y, 11 * h - 6 * t)
    b = noise(9 * y - t * 3, 13 * x, 17 * h - 8 * t)
    s = x + 0.064 * sin(7 * h + 8 * x - 3 * t) * h + 0.056 * a + 0.035 * b
    v = y + 0.044 * b
    z = h + 0.025 * a
    ar = noise(33 * s + 3 * t, 29 * v + 3 * t, 19 * z - 10 * t)
    br = noise(41 * v, 48 * s - 3 * t, 26 * z - 16 * t)
    s = s + 0.029 * ar + 0.018 * br
    v = v + 0.022 * br
    fine = noise(91 * s + t, 82 * v, 92 * z - t * 29)
    s += fine * 0.008
    field = np.full(s.shape, -2.0, np.float32)
    # Non-uniform heat sources run parallel to and between the firewood.
    for j, (cx, cy, base, w, r, high) in enumerate(
        [
            (-0.49, 0.005, 0.11, 0.084, 0.107, 0.4),
            (-0.319, -0.085, 0.205, 0.094, 0.089, 0.57),
            (-0.18, 0.04, 0.16, 0.086, 0.11, 0.64),
            (-0.002, -0.031, 0.21, 0.115, 0.103, 0.59),
            (0.069, 0.12, 0.202, 0.083, 0.069, 0.41),
            (0.204, -0.071, 0.19, 0.104, 0.117, 0.60),
            (0.391, 0.047, 0.13, 0.101, 0.082, 0.49),
            (0.498, -0.061, 0.081, 0.056, 0.07, 0.37),
            (-0.146, 0.18, 0.105, 0.078, 0.052, 0.274),
            (0.25, 0.166, 0.12, 0.058, 0.075, 0.341),
        ]
    ):
        l = (z - base) / high
        # Very low frequency sway, taper, and short flares.
        mid = cx * (1.0 - 0.32 * h) + 0.031 * sin(6 * t + 9 * h + 7 * j)
        d = ((s - mid) / w) ** 2 + ((v - cy) / r) ** 2
        shape = (
            1.08
            - 0.82 * l
            - d
            - 0.18 * l * l
            + 0.27 * sin(6 * t + 9 * j - 7 * h)
            + 0.18 * sin(11 * t - 3 * j - 18 * h)
        )
        np.maximum(field, np.minimum(6.0 * l + 0.8, shape), out=field)
    turbulence = 0.26 * ar + 0.19 * br + 0.115 * fine
    edge = np.clip(field + turbulence, 0, 1)
    core = np.clip(field * 0.82 + 0.23 * ar + 0.22 * br + 0.09 * fine - 0.55 * z, 0, 1)
    # The cooler outer shell is orange, the hot interior nearly white.
    strength = (
        (edge * (0.98 - core) * 0.37 + 1.45 * core**1.42)
        * np.clip(1.0 - ((h - 0.24) / 0.88) ** 4, 0.0, 1.0)
        * np.clip((h - 0.035) / 0.085, 0, 1)
    )
    strength *= np.clip((0.329 - np.abs(y)) / 0.055, 0, 1)
    strength[strength < 0.006] = 0
    return strength


def prepare(path):
    path.mkdir(exist_ok=True, parents=True)

    def save(k):
        np.save(path / f"{k:03}.npy", flames(k, SCALE).astype("f2"))

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(save, range(N)))


def layer_mesh(assets):
    return glb(
        assets,
        "FlameSlice",
        [(-0.8, 0.0, 0.0), (-0.8, 1.12, 0.0), (0.8, 1.12, 0.0), (0.8, 0.0, 0.0)],
        [(0.0, 0.0, -1.0)] * 4,
        [(0.0, 1.0), (0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
        [(0, 1, 2), (2, 3, 0)],
    )


FLAME_SHELLS = 18
ANGLES = 12
HEIGHT = 112
FLAME_POWER = [11.0, 7.0, 2.8]


def wick_mesh(assets):
    """Nested emitting surfaces. Each shell adds only its radial interval."""
    sections = []
    a, v = np.meshgrid(np.linspace(0, 1, 25), np.linspace(0, 1, 33))
    h = (1.0 - np.cos(math.pi * v)) * 0.5
    # The upper third leans away from the burner as the plume narrows.
    curve = 0.42 * h * h - 0.066 * np.sin(math.tau * h)
    radius = np.maximum(0.001, 2.966 * (1.0 - h) * np.sqrt(h * (1.0 - h)))
    for layer in range(FLAME_SHELLS):
        r = radius * (layer + 0.5) / FLAME_SHELLS
        p = np.stack([r * np.cos(math.tau * a) + curve, h, r * np.sin(math.tau * a)], axis=-1)
        x = (layer * ANGLES + 0.5 + a * (ANGLES - 1)) / (FLAME_SHELLS * ANGLES)
        y = (0.5 + (1.0 - h) * (HEIGHT - 1)) / HEIGHT
        sections.append(sheet(p, (x, y), (a, v), (0, 0, 1, 1), wrap=True))
    p, n, uv, f, _ = combine(sections)
    return glb(assets, "Wick", p, n, uv, f)


def flame_radiance(index):
    # Evaluate the radial luminance profile for each height/angle. Its
    # finite differences add up to the correct radiance at the centre.
    phase = math.tau * index / N
    h = np.linspace(1, 0, HEIGHT)[:, None, None]
    r = np.linspace(0, 1, FLAME_SHELLS + 1)[None, :, None]
    a = np.linspace(0, math.tau, ANGLES)[None, None, :]
    intensity = 1.0 + 0.083 * math.sin(5 * phase) + 0.052 * math.sin(11 * phase + 1.3)
    drift = 0.051 * np.sin(6 * phase - 9 * h + a) + 0.031 * np.cos(2 * phase + h * 5.0 - 2 * a)
    width = 0.758 + 0.058 * np.sin(4 * phase - 8 * h) + drift
    # A cooler blue-violet reaction zone at the wick gives way to a hot
    # inner core and orange incandescent soot up to the thinning tip.
    y = h + 0.028 * np.sin(4 * phase + a) * h
    heel = np.exp(-(((y - 0.093) / 0.082) ** 2))
    rise = np.clip((y - 0.046) * 4.7, 0.0, 1.0)
    rise = rise * rise * (3.0 - 2.0 * rise)
    tip = 1.0 - np.clip((y - 0.60) * 2.79, 0.0, 1.0) ** 1.42
    warm = rise * tip * intensity

    def profile(w):
        energy = np.maximum(1.0 - (r / w) ** 2, 0.0) ** 1.7
        return (energy[:, :-1] - energy[:, 1:])[..., None]

    flux = profile(width * 1.03) * warm[..., None] * np.array([10.8, 2.8, 0.26])
    flux += profile(width * 0.71) * (warm**1.35)[..., None] * np.array([21.6, 11.3, 2.39])
    flux += profile(width * 0.97) * heel[..., None] * np.array([0.37, 0.38, 1.38])
    flux *= np.clip(34 * h, 0.0, 1.0)[..., None]
    return flux.reshape(HEIGHT, -1, 3)


def candles(scene, assets, group, write_texture, emit):
    stride = ANGLES * FLAME_SHELLS
    atlas = np.zeros((8 * HEIGHT, 8 * stride, 3), np.uint8)
    for i in range(N):
        x, y = i % 8 * stride, i // 8 * HEIGHT
        atlas[y : y + HEIGHT, x : x + stride] = srgb(flame_radiance(i) / np.array(FLAME_POWER))
    write_texture(assets / "textures/wick.png", Image.fromarray(atlas), uid("wick"), 8 * stride, srgb=True)
    fire = emit("Candlelight", wick_mesh(assets), uid("wick"), FLAME_POWER, True, volume=True)
    a, h = np.meshgrid(np.linspace(0, 1, 17), np.linspace(0, 1, 13))
    r = 0.00146 * (1.0 - 0.89 * h**16)
    p = np.stack([r * np.cos(math.tau * a) + 0.0028 * h * h, 0.014 * h, r * np.sin(math.tau * a)], axis=-1)
    points, normals, uv, faces, _ = sheet(p, (a, h), (a, h), (0, 0, 1, 1), wrap=True)
    char = glb(assets, "Char", points, normals, uv, faces)
    material = uid("emitter/char")
    (assets / "materials/char.material.toml").write_text(
        fields(
            {
                "uid": material,
                "base_color": [0.011, 0.004, 0.002, 1.0],
                "metallic": 0.0,
                "roughness": 0.95,
                "emissive_factor": [0.14, 0.014, 0.004],
            }
        ),
        encoding="utf8",
    )
    render = {"mesh": char, "materials": [material], "cast_shadow": False, "receive_shadow": False}
    for i, p in enumerate(
        [
            (-8.6818, 1.3586, 4.998),
            (-8.5829, 1.5435, 4.828),
            (-8.803, 1.6907, 4.8446),
            (-5.3516, 0.999, 4.835),
        ]
    ):
        r, height = (0.0185, 0.081) if i == 3 else (0.0115, 0.056)
        scene.add(f"Char {i + 1}", p, rot=[0.0, i * 2.0, 0.0], parent=group, mesh_renderer=render)
        scene.add(
            f"Wick {i + 1}",
            [p[0], p[1] + 0.005, p[2]],
            rot=[0.0, i * 2.0, 0.0],
            scale=[r, height, r],
            parent=group,
            mesh_renderer=fire,
        )


def layers(grid):
    # Integrate disjoint depth intervals. Keep more layers near the centre
    # where the plume is brightest. Z increases towards the chimney wall.
    bounds = [0, 24, 34, 44, 54, 77]
    f = np.power(np.maximum(grid * 0.855, 0.0), 1.73)
    color = f[..., None] * (
        np.array([1.0, 0.142, 0.009], "f") + f[..., None] * np.array([0.0, 0.33, 0.053], "f")
    )
    for a, b in itertools.pairwise(bounds):
        rgb = color[:, a:b].sum(1) * (45.0 / SCALE)
        yield rgb.transpose(1, 0, 2)[::-1]


def atlas(heat, assets, write_texture):
    # Emission is stored as sRGB times a per-channel HDR factor. A border
    # around each cell keeps bilinear footprints off its neighbours.
    result = np.zeros((5, 136 * 8, 192 * 8, 3), np.uint8)
    for frame in range(N):
        grid = np.load(heat / f"{frame:03}.npy").astype(np.float32)
        x, y = frame % 8 * 192 + 3, frame // 8 * 136 + 3
        for idx, radiance in enumerate(layers(grid)):
            result[idx, y : y + 130, x : x + 186] = srgb(radiance / np.array(RADIANCE, "f"))
    for i, pixels in enumerate(result):
        write_texture(
            assets / f"textures/flame_{i}.png", Image.fromarray(pixels), uid(f"flame/{i}"), 1536, srgb=True
        )


def srgb(v):
    color = np.clip(v, 0.0, 1.0)
    return np.rint(
        255 * np.where(color <= 0.0031308, color * 12.92, 1.055 * np.power(color, 1 / 2.4) - 0.055)
    ).astype(np.uint8)


def add_fire(scene, assets, heat, write_texture, rebuild):
    group = scene.group("Firelight")
    mesh = layer_mesh(assets)
    if rebuild or not (assets / "textures/flame_4.png").exists():
        atlas(heat, assets, write_texture)

    def emit(name, index, texture, power, additive, volume=False):
        mat = uid(f"emitter/{name}")
        settings = {
            "uid": mat,
            "base_color": [0.0, 0.0, 0.0, 1.0],
            "metallic": 0.0,
            "roughness": 1.0,
            "double_sided": additive and not volume,
            "alpha_mode": "additive" if additive else "opaque",
            "emissive_factor": power,
            "emissive_texture": texture,
        }
        if additive and not volume:
            settings["uv_transform"] = [186 / 192, 130 / 136, 3 / 192, 3 / 136]
        src = fields(settings)
        src += "\n[emissive_animation]\n" + fields({"columns": 8, "rows": 8, "fps": 24.0})
        (assets / f"materials/{name}.material.toml").write_text(src, encoding="utf8")
        return {"mesh": index, "materials": [mat], "cast_shadow": False, "receive_shadow": False}

    for i, z in enumerate((0.16, 0.078, 0.0, -0.08, -0.166)):
        name = f"Embers_{i}"
        renderer = emit(name, mesh, uid(f"flame/{i}"), [12.0, 5.86, 0.93], True)
        scene.add(name, [-7.775, -0.005, 14.03 + z], parent=group, mesh_renderer=renderer)

    candles(scene, assets, group, write_texture, emit)
