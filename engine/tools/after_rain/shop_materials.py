"""Direct Principled BSDF inputs, shared by Cycles and the Falx scene exporter."""

from pathlib import Path

import bpy

from shop_assets import MODELS, PBR


def tex(tag, channel):
    return PBR / f"shop_{tag}_{channel}.png"


def material(tag, color, rough=.48, metal=0., normal=None, tile=1., emission=None, glass=False):
    m = bpy.data.materials.new("Shop_" + tag)
    m["shop_tile_m"] = tile
    shader = m.node_tree.nodes.get("Principled BSDF")
    tree = m.node_tree

    def connect(slot, value, row):
        if not isinstance(value, Path):
            shader.inputs[slot].default_value = (*value, 1.) if isinstance(value, tuple) else value
            return
        image = bpy.data.images.load(str(value), check_existing=True)
        image.filepath = str(value)
        image.colorspace_settings.name = "sRGB" if slot == "Base Color" else "Non-Color"
        node = tree.nodes.new("ShaderNodeTexImage")
        node.image = image
        node.location = (-850, 350 - 290 * row)
        socket = node.outputs["Color"]
        if slot == "Normal":
            tangent = tree.nodes.new("ShaderNodeNormalMap")
            tangent.location = (-470, -520)
            tree.links.new(socket, tangent.inputs["Color"])
            socket = tangent.outputs["Normal"]
        tree.links.new(socket, shader.inputs[slot])

    connect("Base Color", color, 0)
    connect("Roughness", rough, 1)
    connect("Metallic", metal, 2)
    if normal is not None:
        connect("Normal", normal, 3)
    if emission:
        connect("Emission Color", emission[0], 4)
        connect("Emission Strength", emission[1], 5)
    if glass:
        connect("Alpha", .18, 0)
        connect("Transmission Weight", .82, 0)
        connect("IOR", 1.45, 0)
    return m


def bike_materials():
    m = {}
    for tag, scale in [("tank", .53), ("steel", .34), ("alloy", .42),
                       ("japan", .39), ("brass", .33), ("casting", .41), ("rubber", .27),
                       ("tread", .24)]:
        m[tag] = material(tag, tex(tag, "diff"), tex(tag, "rough"), tex(tag, "metal"),
                          tex(tag, "nor_gl"), scale)
    m["seat"] = material("seat", tex("seat", "diff"), tex("seat", "rough"),
                         normal=PBR / "shop_brown_leather_nor_gl.jpg", tile=.39)
    m["chrome"] = material("polished", (.64, .63, .60), .155, .945,
                           normal=tex("steel", "nor_gl"), tile=.372)
    m["lathe"] = material("SpunAlloy", tex("lathe", "diff"), tex("lathe", "rough"),
                          .865, tex("lathe", "nor_gl"))
    m["bead"] = material("RainBead", (.735, .776, .803), .076, glass=True)
    m["bead"].node_tree.nodes["Principled BSDF"].inputs["IOR"].default_value = 1.333
    m["gold"] = material("pinstripe", (.63, .31, .093), .235, .79)
    m["seal"] = material("seal", (.0055, .005, .005), .49)
    m["head"] = material("headlamp", tex("lens", "diff"), .156, .58, emission=((1., .68, .39), 7.))
    m["tail"] = material("tail_lamp", (.39, .003, .002), .17, .33, emission=((1., .014, .002), 4.))
    m["amber"] = material("amber", (.58, .11, .012), .205, .21)
    m["indicator"] = material("indicator", tex("indicator", "diff"), tex("indicator", "rough"),
                              .246, tex("indicator", "nor_gl"))
    m["resin"] = material("resin", (.223, .079, .009), .225, .246)
    m["dial"] = material("dial", (.021, .017, .013), .23)
    m["ivory"] = material("ivory", (.72, .62, .47), .45)
    return m


def workshop_materials():
    m = bike_materials()
    for tag in ["frames", "enamel"]:
        m[tag] = material(tag, tex(tag, "diff"), tex(tag, "rough"), tex(tag, "metal"),
                          tex(tag, "nor_gl"), .95)

    for tag, source, scale in [
        ("wall", "brick_wall_006", 2.64), ("sill", "metal_plate_02", 1.85),
        ("floor", "worn_concrete_floor", 2.38), ("door", "black_painted_planks", 1.53),
        ("bench", "wood_table_worn", 1.08),
    ]:
        metal = PBR / f"shop_{source}_Metal.jpg"
        normal = tex(tag, "nor_gl") if tag in ("bench", "floor") else PBR / f"shop_{source}_nor_gl.jpg"
        m[tag] = material(tag, tex(tag, "diff"), tex(tag, "rough"),
                          metal if metal.exists() else 0., normal, scale)

    for tag, source, scale in [("oldwood", "wood_planks_dirt", 1.88),
                               ("green", "green_metal_rust", .89),
                               ("rust", "rusty_metal_04", 1.1)]:
        metal = PBR / f"shop_{source}_Metal.jpg"
        m[tag] = material(tag, PBR / f"shop_{source}_Diffuse.jpg", PBR / f"shop_{source}_Rough.jpg",
                          metal if metal.exists() else 0., PBR / f"shop_{source}_nor_gl.jpg", scale)

    m["peg"] = material("peg", tex("peg", "diff"), tex("peg", "rough"),
                        normal=tex("peg", "nor_gl"), tile=.512)
    m["label"] = material("label", tex("tins", "diff"), .65)
    m["rag"] = material("oiled_cotton", tex("rag", "diff"), .76,
                        normal=tex("rubber", "nor_gl"), tile=.553)
    m["glass"] = material("RainGlass", tex("rain", "diff"), tex("rain", "rough"),
                          normal=tex("rain", "nor_gl"), glass=True, tile=1.12)
    m["bulb"] = material("filament", (.94, .73, .42), .17,
                         emission=((1., .46, .14), 24.))
    m["shade"] = material("reflector", (.81, .66, .43), .47, .13)
    for name in MODELS:
        m[name] = material(name, PBR / f"shop_{name}_diff_1k.jpg", tex(name, "rough"),
                           tex(name, "metal"), PBR / f"shop_{name}_nor_gl_1k.jpg")
    return m
