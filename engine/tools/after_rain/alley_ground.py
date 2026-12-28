"""Preserve the source asphalt layers, crown, drain, and painted wetness.

The source Cycles material blends four scan sets with noise, displacement,
and per-vertex paint. Bake only its surface properties. Direct light,
reflections, shadows, and indirect illumination stay independent.
"""
import numpy as np

from common import WORK, cache_output, cache_valid

BAKED = WORK / "asphalt-v1.npz"
LEVEL = -.093
FLOOR = "floor_01_Main_02"


def planar_uv(xy):
    # Leave a 5 cm dilation margin at the limits of the original road.
    return ((xy + [4.25, 8.05]) / [8.5, 22.3]).astype(np.float32)


def relief(x, y):
    """Additional wear in metres. Apply to road and scattered debris alike."""
    def patch(cx, cy, rx, ry):
        return np.exp(-((x - cx) / rx)**2 - ((y - cy) / ry)**2)

    active = np.clip((2.02 - abs(x)) * 3, 0, 1) * np.clip((4.4 - y) * 1.6, 0, 1)
    manhole = np.clip((np.hypot(x - .024, y - .592) - .32) * 7, 0, 1)
    # The centre dips 10 cm below the edges on the source mesh. Build up
    # worn aggregate in the gutter, and deepen two worn tyre tracks.
    gutter = .037 * np.exp(-(x / .59)**2)
    worn = .079 * patch(1.16, -.34, .79, 1.05) + .054 * patch(-.86, .62, .55, .77)
    worn += .058 * patch(.96, 1.04, .62, .65) + .036 * patch(.52, -.96, .73, .72)
    worn += .042 * patch(.78, 2.37, .55, .94) + .035 * patch(-.7, 3.2, .51, .54)
    worn += .039 * patch(.01, -.57, .77, .35) + .032 * patch(-1.15, -1.81, .45, .58)
    aggregate = (.0060 * np.cos(10. * x + 5.6 * y) * np.sin(5.7 * x + 11. * y)
                 + .0043 * np.sin(20. * x - 18.3 * y + np.cos(5.4 * x))
                 + .0031 * np.cos(46. * x + 27.9 * y) * np.sin(25. * x + 35. * y))
    return active * manhole * (gutter - worn + aggregate + .014)


def positions(mesh, matrix):
    raw = np.zeros(len(mesh.vertices) * 3, np.float32)
    mesh.vertices.foreach_get("co", raw)
    return raw.reshape(-1, 3) @ matrix[:3, :3].T + matrix[:3, 3]


def reshape(scene):
    """Freeze the evaluated road, keeping original fields and material slots."""
    import bpy
    floor = scene.objects["Floor_main"]
    evaluated = floor.evaluated_get(bpy.context.evaluated_depsgraph_get())
    frozen = evaluated.data.copy()
    floor.modifiers.clear()
    floor.data = frozen
    for name in ("Floor_main", "leaves", "stones", "grass", "weed_plants"):
        obj = scene.objects[name]
        mesh, matrix = obj.data, np.asarray(obj.matrix_world, np.float32)
        p = positions(mesh, matrix)
        p[:, 2] += relief(p[:, 0], p[:, 1])
        local = (p - matrix[:3, 3]) @ np.linalg.inv(matrix[:3, :3]).T
        mesh.vertices.foreach_set("co", local.astype(np.float32).ravel())
        mesh.update()
    bpy.context.view_layer.update()
    return floor


def threshold_faces(mesh, matrix):
    """Test whole blade footprints against the drain and inside edge of the slab."""
    x, y, _ = positions(mesh, matrix).T
    indices = np.empty(len(mesh.loop_triangles) * 3, np.int32)
    mesh.loop_triangles.foreach_get("vertices", indices)
    faces = indices.reshape(-1, 3)
    # Some blades cross a boundary with all three tips outside the rectangle.
    # A conservative overlap also keeps the last few millimetres off the jamb.
    tx, ty = x[faces], y[faces]
    drain = (tx.max(axis=1) > 1.63) & (ty.max(axis=1) > -1.90) & (ty.min(axis=1) < -.11)
    slab = (tx.max(axis=1) > 2.) & (ty.max(axis=1) > -2.) & (ty.min(axis=1) < 3.)
    return x, y, faces, faces[(tx.min(axis=1) < 2.40) & (drain | slab)]


def clear_threshold(scene):
    """Remove grass rooted beneath the new door sweep, including the bake copy."""
    import bmesh
    from alley_stage import SHOP
    from alley_uv import components
    from shop import DOOR_ANGLE, DOOR_HINGE

    pivot = SHOP @ DOOR_HINGE
    for name in ("grass", "weed_plants"):
        obj = scene.objects[name]
        matrix = np.asarray(obj.matrix_world, np.float32)
        x, y, faces, overlap = threshold_faces(obj.data, matrix)
        dx, dy = pivot.x - x, y - pivot.y
        sector = ((dx > -.12) & (np.hypot(dx, dy) < 1.64)
                  & (dy * np.sin(DOOR_ANGLE) - dx * np.cos(DOOR_ANGLE) > -.1))
        contact = sector
        contact[overlap] = True
        if not contact.any():
            continue
        # A cut through the middle of a blade would leave a floating tip.
        roots = components(faces, len(x))
        cut = np.flatnonzero(np.isin(roots, roots[contact]))
        bm = bmesh.new()
        bm.from_mesh(obj.data)
        bm.verts.ensure_lookup_table()
        bmesh.ops.delete(bm, geom=[bm.verts[int(i)] for i in cut], context="VERTS")
        bm.to_mesh(obj.data)
        bm.free()
        obj.data.update()
        if len(threshold_faces(obj.data, matrix)[-1]):
            raise ValueError(f"{name} still intersects the shop drain or slab")


def bake_asphalt(scene):
    """Bake from the original shader UV to a separate street-space chart."""
    import bpy
    if cache_valid(BAKED):
        return
    width, height = 2048, 4096
    floor = scene.objects["Floor_main"]
    mesh = floor.data.copy()
    obj = bpy.data.objects.new("PBR | Asphalt", mesh)
    obj.matrix_world = floor.matrix_world.copy()
    bake = bpy.data.scenes.new("PBR | Road only")
    bake.collection.objects.link(obj)
    bake.render.engine = "CYCLES"
    bake.cycles.samples = 1
    bake.cycles.use_denoising = False
    bake.render.bake.target = "IMAGE_TEXTURES"
    bpy.context.window.scene = bake
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    mat = mesh.materials[0].copy()
    mesh.materials[0] = mat
    nodes = mat.node_tree.nodes
    target = nodes.new("ShaderNodeTexImage")
    nodes.active = target
    layer = mesh.uv_layers.new(name="Street")
    mesh.uv_layers["UVMap"].active_render = True
    mesh.uv_layers.active = layer
    p = positions(mesh, np.asarray(obj.matrix_world, np.float32))
    ix = np.zeros(len(mesh.loops), np.int32)
    mesh.loops.foreach_get("vertex_index", ix)
    layer.uv.foreach_set("vector", planar_uv(p[ix, :2]).ravel())
    maps = {}
    for kind in ("DIFFUSE", "ROUGHNESS", "NORMAL"):
        print(f"Cycles road bake: {kind}", flush=True)
        image = bpy.data.images.new("Street surface", width=width, height=height, float_buffer=True)
        image.colorspace_settings.name = "Non-Color"
        target.image = image
        nodes.active = target
        result = bpy.ops.object.bake(type=kind, pass_filter={"COLOR"} if kind == "DIFFUSE" else set(),
                                     uv_layer=layer.name, use_clear=True, margin=10)
        if "FINISHED" not in result:
            raise RuntimeError(f"Baking asphalt {kind} failed: {result}")
        raw = np.empty(width * height * 4, np.float32)
        image.pixels.foreach_get(raw)
        value = raw.reshape(height, width, 4)[::-1, :, :3]
        if kind == "ROUGHNESS":
            value = value[:, :, 0]
        if kind == "DIFFUSE":
            value = np.where(value < .0031308, value * 12.92, 1.055 * np.maximum(value, 0) ** (1 / 2.4) - .055)
        maps[kind] = np.clip(value * 255. + .5, 0, 255).astype(np.uint8)
        bpy.data.images.remove(image)
    bpy.context.window.scene = scene
    bpy.data.scenes.remove(bake)
    bpy.data.objects.remove(obj)
    bpy.data.meshes.remove(mesh)
    bpy.data.materials.remove(mat)
    with cache_output(BAKED) as output:
        np.savez(output, **maps)


def puddle_mesh(position, index):
    """Clip a horizontal layer to the actual flooded portion of each triangle.

    Positive signed depth is water, zero is the shoreline. A shared index
    for each clipped edge keeps the boundary watertight and the renderer
    interpolates depth from the water's edge towards the centre.
    """
    depth = LEVEL - position[:, 2]
    # Keep the drain and its iron lip completely above the surface, even
    # at shallow viewing angles where the original pavement dips below it.
    near_cover = np.hypot(position[:, 0] - .024, position[:, 1] - .592)
    # The iron rim extends 346.3 mm from the centre. Allow for the straight
    # chords of the clipped asphalt triangles at the circular boundary.
    depth = np.minimum(depth, near_cover - .350)
    # The channel turns at the courtyard. Drain its far reach gradually
    # instead of filling the complete L-shaped trench to the same level.
    x, y = position[:, 0], position[:, 1]
    end = 3.79 + .19 * np.sin(4.7 * x) + .073 * np.cos(16.7 * x)
    depth = np.minimum(depth, .022 * (end - y))
    candidates = index[depth[index].max(axis=1) > 0.]
    vertices, packed, triangles, lookup = [], [], [], {}

    def point(a, b):
        key = (min(a, b), max(a, b))
        if key not in lookup:
            t = 0. if a == b else depth[a] / (depth[a] - depth[b])
            x, y = (position[a] * (1 - t) + position[b] * t)[:2]
            d = depth[a] if a == b else 0.
            lookup[key] = len(vertices)
            # The scene transform places the plane at its actual water level.
            vertices.append((x, 0., -y))
            packed.append((min(d / .015, 1.), min(d / .04, 1.)))
        return lookup[key]

    for face in candidates.tolist():
        poly = []
        for a, b in zip(face, face[1:] + face[:1]):
            if depth[a] > 0:
                poly.append(point(a, a))
            if (depth[a] > 0) != (depth[b] > 0):
                poly.append(point(a, b))
        for i in range(2, len(poly)):
            triangles.append((poly[0], poly[i - 1], poly[i]))
    p = np.asarray(vertices, dtype=np.float32)
    faces = np.asarray(triangles, dtype=np.int32)
    n = np.zeros_like(p)
    n[:, 1] = 1.
    return p, n, p[:, [0, 2]], faces, np.asarray(packed, dtype=np.float32)
