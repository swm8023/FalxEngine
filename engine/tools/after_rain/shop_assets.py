"""Fetch pinned Poly Haven CC0 inputs and prepare the motorcycle workshop.

From the repository root run python -B engine/tools/after_rain/shop_assets.py.
Requires Python with numpy, Pillow and requests, and Blender on PATH.
The scene builder itself is offline, and only reads prepared local files.
"""

import argparse
import hashlib
import os
import shutil
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from functools import partial
from pathlib import Path

CACHE = Path(__file__).resolve().parents[3] / "build/verification/after-rain/shop"
PBR = CACHE / "pbr"
BASE = "https://dl.polyhaven.org/file/ph-assets"

# Each pin covers a specific local source file. Verify it before publishing
# downloaded bytes or reusing them offline. See SHOP_SOURCES.md for credits.
MODELS = {
    "vintage_hand_drill": ("8k", {
        "textures/vintage_hand_drill_arm_1k.jpg": "51d1ada5aea6fb6c25c691203855bd27d21775c43c25e0b551dff379fa078c4a",
        "textures/vintage_hand_drill_diff_1k.jpg": "e5221faef4c68e845763e6626fcb2084140825d575cb54a61d9df1e9f5bf0178",
        "textures/vintage_hand_drill_nor_gl_1k.jpg": "0aec40a07223d733805465209c9ace1ff417a96a3a7873cebfd33225d23a3f44",
        "vintage_hand_drill.bin": "a3fd7673733b9836a98ae8c744edb1a23e52a2bcd079c500e46c9fca16ce4d9c",
        "vintage_hand_drill_1k.gltf": "9c87aac64ad6941db7f919ade5797e940d335d8c6a0e399a7befac9884954406",
    }),
    "rusted_hacksaw": ("8k", {
        "rusted_hacksaw.bin": "3a0cfb36df9b3e66912fd9a9905d20270c30d1d3434a27e691c90c607e27107b",
        "rusted_hacksaw_1k.gltf": "3bd152a8f1a690b0a4fbc2647ae3350f3bf7f4868d322173cf71561d96cd27b1",
        "textures/rusted_hacksaw_arm_1k.jpg": "5fbdcf717d818bd0aef9650d51331ee0038b3c09f2c4bd8bf9e563014bbd670e",
        "textures/rusted_hacksaw_diff_1k.jpg": "ba56abcf31f17bc7b4568516a0c9d7e63f96a9e45f655bfbd92e960944d04378",
        "textures/rusted_hacksaw_nor_gl_1k.jpg": "f60050def8fd873dff5c668d00bd8c20903cc72b4c6c0ed231ae8b52ee8d48fd",
    }),
    "tongue_groove_pliers": ("4k", {
        "textures/tongue_groove_pliers_arm_1k.jpg": "2546f5084774ebdb9d4552117c3a6d35a2bf04feb915dcf104563e35b53c15a0",
        "textures/tongue_groove_pliers_diff_1k.jpg": "f2db001ba82e1cdc0a0f21e50d7a41bed15580ba51862fe9cd62d35d547e3a53",
        "textures/tongue_groove_pliers_nor_gl_1k.jpg": "000ca9095c0570e873b269c16f594af22af405b95ca7727ed4b5def5b0dddc02",
        "tongue_groove_pliers.bin": "04827e97353d28a6667e8700760395e71661ef0d1ac7afd9287aa8d17c7d33c4",
        "tongue_groove_pliers_1k.gltf": "c39782eb7fa9d49999f9649a492963952f65b5cd3367486b1405cc44a94e501e",
    }),
    "bench_vice_01": ("4k", {
        "bench_vice_01.bin": "47b80c649a7791a7f3ea95d3dca929506a8c2e89506d3982a1a3380dcd3333ee",
        "bench_vice_01_1k.gltf": "52e61b473f1a7840ddbdabf024cca8dd32e07f694bd247e3a74e8ef5d9a101e2",
        "textures/bench_vice_01_arm_1k.jpg": "49d396c052622c12864e3cbfa7dc982e0bb4117bc37fccc15703a97af1b9f24c",
        "textures/bench_vice_01_diff_1k.jpg": "e453c1bc7c283fb6a9c8da0638173809dfafb8310f5e81112705f5ecf88b5ab7",
        "textures/bench_vice_01_nor_gl_1k.jpg": "691b3a3888e689785bdd792522769839cd662d841071e2ea11184b70c012a65e",
    }),
    "adjustable_wrench": ("8k", {
        "adjustable_wrench.bin": "6a61050c0eb32f4139c49168fe403f04d255e9ca9255bc293e4cd4f503bd5883",
        "adjustable_wrench_1k.gltf": "1fc7df249bd4aa5f8cad48eb0b23381bad305b17a3095d06758d76ac1605fea1",
        "textures/adjustable_wrench_arm_1k.jpg": "0fe9de7c2fce586621364cc02549d524e31b99831d93b330a51175b42e4a276a",
        "textures/adjustable_wrench_diff_1k.jpg": "d4725eb3c741e337c28c0ed57712ecdfb5f3ee34f130907e34cea0b8e7809595",
        "textures/adjustable_wrench_nor_gl_1k.jpg": "68eb00858eefe4d80a75640c81dc4b202a3b946fd5800d7d2ea3cad29d8e0120",
    }),
    "combination_wrench": ("4k", {
        "combination_wrench.bin": "799674a7f462991b17badd71e32d51fe92b3f8d88156ad38663c1da8d441e8c3",
        "combination_wrench_1k.gltf": "9a04c36b03f25550495c32e36522b603b23b30ad4eb5f55c1bb20cfc41d64444",
        "textures/combination_wrench_arm_1k.jpg": "ab406ce49461fa36e197ded4fa7950ab5947237f7f6c17ed289271b51e493403",
        "textures/combination_wrench_diff_1k.jpg": "5cbfc5a8603d95cd310e299042d7e7a458e287dd6ca74a53228ff70c22d96071",
        "textures/combination_wrench_nor_gl_1k.jpg": "08bcbb3b7ff3690c55b5368341843b43b2e8f7a1276315f38e1d7ec37107d8dd",
    }),
    "cross_pein_hammer": ("8k", {
        "cross_pein_hammer.bin": "dbf5c3691425c75ae60cbba13455125daddc51b05ebe7dad93e4a05875394c9c",
        "cross_pein_hammer_1k.gltf": "c198c0d9213a7ee9d6872f8c1edd7e2c0cad3814d173d31127ff2812c8895a6c",
        "textures/cross_pein_hammer_arm_1k.jpg": "0c99266770bc95bb7df76db7fd65dde581ffcb3ad6434869dde4954f152257a7",
        "textures/cross_pein_hammer_diff_1k.jpg": "911025292459eacbcaa0a0b07265e96c6562152339fc0c727369dfe9ef45d9b1",
        "textures/cross_pein_hammer_nor_gl_1k.jpg": "cab11318330482b997c51be786b7ca9f627634478408aaa08ac745bed704b2cc",
    }),
    "flathead_screwdriver": ("4k", {
        "flathead_screwdriver.bin": "d6cf744aa352c7ed92532c2aaa98e84baf2936361aa07025a6665a8d9ca0b9b0",
        "flathead_screwdriver_1k.gltf": "68518d28dcd55f26ba68fbdeec7b7a6b2b2fa688f96519f65fceac32b230d60a",
        "textures/flathead_screwdriver_arm_1k.jpg": "ce2bc32aa261c2992b4d05510aabddca53df17fe5ab28fabb2d762e0c1d584c5",
        "textures/flathead_screwdriver_diff_1k.jpg": "6b281acc2d4a1a50758bca3230d4e1077fb12975798412d48734ee3ef5247864",
        "textures/flathead_screwdriver_nor_gl_1k.jpg": "fe4b098af6a384e104beed71bb4a08b0e5b476844a7c267fa8d4c88cdacdcc68",
    }),
    "oil_tin": ("4k", {
        "oil_tin.bin": "451a4e86538771566c7f049fbcd5662952d53b2960c3a312542adcd012b95082",
        "oil_tin_1k.gltf": "abf6f4bae28bfdc8834e428b2d422b95b52aa532e38ee835d98e37bdaee7e69a",
        "textures/oil_tin_arm_1k.jpg": "d1877a3a060addbbe0a1390c2ccbff1f5f3fa7358115f88c3bd9bdf48782066b",
        "textures/oil_tin_diff_1k.jpg": "6ceb66c99081fb1b5528176b2ee57423b951b0a7c9f4624c85f144715e9b6fb5",
        "textures/oil_tin_nor_gl_1k.jpg": "6002933496c5f9cab97f24daa6a1b743f8b052f98ae45135fc052bbdd35b0d19",
    }),
    "old_drill_press": ("8k", {
        "old_drill_press.bin": "9ba55c8bd04686e021f706c30ebca9aee01f8ce7003fc31541bf47f39a7d33f8",
        "old_drill_press_1k.gltf": "b1ac11759c277e38fb0be776ba99802c131b9b7086141a5452398f91668bcfc2",
        "textures/old_drill_press_arm_1k.jpg": "8142e35affbca8d66ec4c036c4e722a31f54bdb6a6bf08d47a35912c8bb70bdb",
        "textures/old_drill_press_diff_1k.jpg": "f89f24f6fa5d2302accb28ae77f0a2bc575de584f5b2bbad6ba1fd5f08f1234d",
        "textures/old_drill_press_nor_gl_1k.jpg": "53be8dd65bb91bab307e5c8074cb7e74873a39be07d5a5aa74be7d141f88c703",
    }),
    "pliers": ("4k", {
        "pliers.bin": "df719ce479fb60a35d2424ef678b2c3a47f15d7c5968928da737614df7395ce8",
        "pliers_1k.gltf": "7d347749569fc43cb256db9b077ba4eae16586c927b3ac8c3af119561a00bc34",
        "textures/pliers_arm_1k.jpg": "9b2727ee86ad98c170b6637618d45a347edc34001dbff493403c39b74b6212b6",
        "textures/pliers_diff_1k.jpg": "57d3be6ebd943ef734b9073180f8bce5f30cb34e49e3bdcdd5a2eec231acc3a4",
        "textures/pliers_nor_gl_1k.jpg": "603a2b5b3b8731ea650378b966d858752d2ecf4b07f0a3446e81fe40b77fa644",
    }),
    "screwdrivers_02": ("8k", {
        "screwdrivers_02.bin": "d9994fae21cbef33482300099053d85056d8f6c41885476d3a6f548f169c3ac7",
        "screwdrivers_02_1k.gltf": "9ca01adafef10d8abd0e8bca4672c874e3d3950c8c81b1b74627a47fe152de23",
        "textures/screwdrivers_02_arm_1k.jpg": "57b5d74d119f0d4e3953d8d40a0e72ac387d7278bf2c2114c59388a287057c72",
        "textures/screwdrivers_02_diff_1k.jpg": "2ddfa1712536ee93b588ed920f5e629bdcfeb76d0dc11b021e50e8df3af0f7e9",
        "textures/screwdrivers_02_nor_gl_1k.jpg": "f28e09515852e2f756563f18f8b8b898921299fde849b5b6e600d823203a1cf0",
    }),
    "small_oil_can_01": ("8k", {
        "small_oil_can_01.bin": "f517be075ab100969ea6d0fa877becdc2c5cf526d9bd95c4fcb84313edbd2a55",
        "small_oil_can_01_1k.gltf": "587aba1ab9138a33fc66b41f03c36f1d463bc7b8337ab54d379b7023634c7b18",
        "textures/small_oil_can_01_arm_1k.jpg": "256bb8695c92f224c15ff29d0dcac297d189830f931b0e64e1a35ad036158d2a",
        "textures/small_oil_can_01_diff_1k.jpg": "393441955d94540b724f8eb8b86723af7fdee68ae743b4a3e85805807f2eaf88",
        "textures/small_oil_can_01_nor_gl_1k.jpg": "bbb3c0e4600fe307ad50ca429261ba7d1b81a477871571e7737e7b8f23fa234c",
    }),
    "old_tyre": ("4k", {
        "old_tyre.bin": "659e7982c2de92ca1d13194c97bf112b6dec22d91daecc88e3912d37ce1b7252",
        "old_tyre_1k.gltf": "ba7b417eb3dc747c356ac3cd1f125754755684eb664737a9f1fc9e490c0b766e",
        "textures/old_tyre_arm_1k.jpg": "3bcf192f5b99a7a574f9e21e75927043e6726c601a5da15e3210a31db05e12d4",
        "textures/old_tyre_diff_1k.jpg": "0e34ce658c0844c0c94022233226d495930d514c917a5fa15ffee4760567439e",
        "textures/old_tyre_nor_gl_1k.jpg": "34b716e140408985ddbab7d4bf1d8d430edf834cd2fd4639d82b14cb393fa73e",
    }),
    "metal_stool_02": ("8k", {
        "metal_stool_02.bin": "17127317d391eb90ce3446739463b1067cc490210db821769b7a46bd1ff02e1c",
        "metal_stool_02_1k.gltf": "de8d603993443294b8a0aed48ea631ac38f2b15872491ea929551f72be726fcb",
        "textures/metal_stool_02_arm_1k.jpg": "dff17b725379af449dae2af9f5224d8b3e863d2dbd645f13d5f4c8b2c9aa1999",
        "textures/metal_stool_02_diff_1k.jpg": "6dd23ca9932da71c37eb537e7d996e1cc7fc8752c566cec0f7e18690c06f07af",
        "textures/metal_stool_02_nor_gl_1k.jpg": "65d0a8be725f094222ca5badf388042d76f24e374398fc0cfb579bc03a29a8c6",
    }),
}

TEXTURES = {
    "black_painted_planks": ("2k", {
        "Diffuse.jpg": "36d7fa384d81d52da800d6dec9a0d992fe8444fee05a1e5cc692cf2b07947e83",
        "Rough.jpg": "6bdf2df2c5328762a41c6575af4d2924ebe9dc8ca8d5913d04488e122e2e73e8",
        "nor_gl.jpg": "b02246c35bb5ac4020afb57479469b8019dbf8c0419a8312c2df2c83438cb724",
    }),
    "wood_table_worn": ("2k", {
        "Diffuse.jpg": "165cdba449d56ea8e9675116622b95d7af372b7d7c47b8a98a03fcc630f1d51c",
        "Rough.jpg": "4263780c4b7737b8714eefcbda1b43c28f8e1e0ee2b797c125521cbe6e3889dd",
        "nor_gl.jpg": "a90aaa321194fb41d6e44776c6ee88134e4be416051357a3c9e323cc447c4cf0",
    }),
    "rusty_metal_04": ("1k", {
        "Diffuse.jpg": "37c6757c5b6b2229f61423c7e5013f970e4dafb48070d35f53ed6d08958ed288",
        "Metal.jpg": "090689c9cc3d30f4d1a89dd1160fb85cec04d3492f75695bdc83bbb80b6ad30f",
        "Rough.jpg": "02c2fe5dfd5f4f7a692659261b8c99e103f33fb1a4c363c3e763542fae32d4fe",
        "nor_gl.jpg": "9c432bee334e65e73ff0b20676dd3f0efbed3f91d261a13dc03b9c8c1a4f4eec",
    }),
    "green_metal_rust": ("1k", {
        "Diffuse.jpg": "4509ab0cb1cf6bf9b9f970450a41f83ebd9bff178006deae568ff34b404856fc",
        "Rough.jpg": "f214f22608dd75aa3e7b4da8bffac97c344cbacbc50f49ba0beb0236701a622c",
        "nor_gl.jpg": "8ecb28b0ea4026b740ce492e3f606f61a76bdce1f78cb2e29287bf9a56c54a80",
    }),
    "worn_concrete_floor": ("2k", {
        "Diffuse.jpg": "2229081e063bb440026e647d461a8e4de059f88ef75e9dd4ee9f33aca2fcd5df",
        "Rough.jpg": "e40857938238185e84b4ea3c65952d5c010e7866ef9fd0bc3068076fdd5dee1d",
        "nor_gl.jpg": "0a3fe43a306511e86bdcfeefa82f3fbcb5c5b14c895f56061d22b5d87cc36780",
    }),
    "brick_wall_006": ("2k", {
        "Diffuse.jpg": "6b5e1102e30d38c8b7c9885013bbb063817575567487fbdcf2671ebba5256a4b",
        "Rough.jpg": "3675e6d7aa3c069fecc5be2b79456979966a99f5098888d4baf93b31d2d7febe",
        "nor_gl.jpg": "229b2263753614807f5acd72370e00c47b411088c2bd100a65d62ed17ba67be9",
    }),
    "brown_leather": ("1k", {
        "Diffuse.jpg": "7e9e1d6566d1fd91d4ceb4966c4820361e85d53a7a828b6bab3b2a093a876cd1",
        "Rough.jpg": "f9739ef2da2e3d17b9ec253f5042f61b10dc10f3ae28f6cf6491650d3d1b0ca3",
        "nor_gl.jpg": "506a0b7650c2dea285e247f26ed2d0d6ec38fc10dd584359f0d203e9c082236d",
    }),
    "metal_plate_02": ("1k", {
        "Diffuse.jpg": "6e80877d0e9d5973d96298c6091df7ace906b0a6760afc4f3592e4855f3f1d4c",
        "Metal.jpg": "fb1b120a2be5887dfeebed7a198a8151b292e963713d914b74ed7669434afb41",
        "Rough.jpg": "73a6bd6393f6de7be42058584c2d382f2a3e9148ceabc2d02e748e2c860e74d1",
        "nor_gl.jpg": "58736fbb8aa4fc6690cf8152b174db65caf22a766375b625fb0087e1bc955bc7",
    }),
    "wood_planks_dirt": ("1k", {
        "Diffuse.jpg": "230bb4aabaebde24ead3ae593a48f8f45e93705aaf3cfdc438589bb49c2a7af3",
        "Rough.jpg": "f9b706729bb727d3eeab4794f18d3c4df43760d580342bf28fe8f3f09a68c5e9",
        "nor_gl.jpg": "877bf561c0bc83a583238c5133c221026ff25052f8f567174c6b285af4b74f0e",
    }),
}


def urls(name):
    if name in MODELS:
        binary_res = MODELS[name][0]
        yield f"{name}.bin", f"Models/gltf/{binary_res}/{name}/{name}.bin"
        yield f"{name}_1k.gltf", f"Models/gltf/1k/{name}/{name}_1k.gltf"
        for channel in ("diff", "nor_gl", "arm"):
            file = f"{name}_{channel}_1k.jpg"
            yield f"textures/{file}", f"Models/jpg/1k/{name}/{file}"
    else:
        resolution = TEXTURES[name][0]
        channels = {"Diffuse": "albedo" if name == "brown_leather" else "diff",
                    "Rough": "rough", "nor_gl": "nor_gl"}
        if name in ("rusty_metal_04", "metal_plate_02"):
            channels["Metal"] = "metal"
        for local, suffix in channels.items():
            file = f"{name}_{suffix}_{resolution}.jpg"
            yield local + ".jpg", f"Textures/jpg/{resolution}/{name}/{file}"


def _sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def _download(path, remote, expected):
    """Keep an existing input intact until a verified replacement is ready."""
    import requests

    path.parent.mkdir(parents=True, exist_ok=True)
    headers = {"User-Agent": "FalxEngine After the Rain workshop"}
    for attempt in range(3):
        staged = None
        try:
            with requests.get(f"{BASE}/{remote}", timeout=(15, 90), headers=headers, stream=True) as response:
                response.raise_for_status()
                with tempfile.NamedTemporaryFile(dir=path.parent, suffix=".part", delete=False) as temp:
                    staged = Path(temp.name)
                    for chunk in response.iter_content(256 * 1024):
                        temp.write(chunk)
            # Close all handles before replacing the file on Windows.
            actual = _sha256(staged)
            if actual == expected:
                staged.replace(path)
                return
            problem = ValueError(f"SHA-256 mismatch, expected {expected}, got {actual}")
        except requests.exceptions.RequestException as error:
            status = error.response.status_code if error.response is not None else None
            if status is not None and 400 <= status < 500 and status not in {408, 429}:
                raise RuntimeError(f"Cannot download {path}: {error}") from error
            problem = error
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)
        if attempt < 2:
            time.sleep(2 ** attempt)
    raise RuntimeError(f"Cannot download {path} after 3 attempts: {problem}") from problem


def fetch(name, *, offline=False):
    pins = (MODELS if name in MODELS else TEXTURES)[name][1]
    for filename, remote in urls(name):
        path = CACHE / "cc0" / name / filename
        expected = pins[filename]
        if path.is_file():
            actual = _sha256(path)
            if actual == expected:
                continue
            if offline:
                raise ValueError(f"Offline SHA-256 mismatch for {path}: expected {expected}, got {actual}")
        elif offline:
            raise FileNotFoundError(f"Offline input missing: {path}")
        _download(path, remote, expected)


def prepare():
    from shop_finishes import burnish, road_rubber, weather_door

    import numpy as np
    from PIL import Image

    PBR.mkdir(parents=True, exist_ok=True)

    def write(tag, channel, value):
        # Keep normal and scalar maps out of sRGB during subsequent import.
        pixels = (np.clip(value, 0, 1) * 255 + .5).astype(np.uint8)
        Image.fromarray(pixels).save(PBR / f"shop_{tag}_{channel}.png", compress_level=2)

    for name in MODELS:
        original = CACHE / "cc0" / name / "textures" / (name + "_arm_1k.jpg")
        for channel in ("diff", "nor_gl"):
            source = original.parent / f"{name}_{channel}_1k.jpg"
            shutil.copyfile(source, PBR / ("shop_" + source.name))
        with Image.open(original) as arm:
            for channel, index in [("rough", 1), ("metal", 2)]:
                arm.getchannel(index).save(PBR / f"shop_{name}_{channel}.png")

    # Falx identifies texture sources by basename. Even a reused original
    # normal map needs a unique name rather than a generic nor_gl.jpg.
    for name, (_, pins) in TEXTURES.items():
        for filename in pins:
            source = CACHE / "cc0" / name / filename
            shutil.copyfile(source, PBR / f"shop_{name}_{source.name}")

    # Scanned metal with layered finishes. Paint loss follows the actual
    # corrosion patches so roughness and color change at the same edge.
    def sample(tag, channel, mode):
        file = CACHE / "cc0" / tag / f"{channel}.jpg"
        with Image.open(file) as image:
            return np.asarray(image.convert(mode), dtype=np.float32) / 255

    rust = sample("rusty_metal_04", "Diffuse", "RGB")
    rough = sample("rusty_metal_04", "Rough", "L")
    pitting = sample("rusty_metal_04", "nor_gl", "RGB")
    corrosion = np.clip(1.4 - sample("rusty_metal_04", "Metal", "L") * 2, 0, 1)
    relief = np.linalg.norm(pitting[:, :, :2] - .5, axis=2)
    grit = rough - rough.mean()
    # sRGB base coat, exposed base metal, microsurface finish and paint wear.
    for tag, tint, shine, gloss, wear in [
        ("tank", (.414, .202, .107), .67, .332, .32),
        ("japan", (.092, .085, .078), .40, .255, .11),
        ("steel", (.71, .69, .64), .94, .275, .075),
        ("alloy", (.49, .475, .445), .86, .455, .30),
        ("brass", (.69, .49, .255), .88, .365, .19),
        ("casting", (.145, .135, .122), .69, .465, .26),
        ("frames", (.11, .105, .092), .47, .36, .34),
        ("enamel", (.12, .188, .159), .41, .385, .23),
        ("rubber", (.10, .095, .089), .01, .59, .047),
        ("tread", (.111, .106, .104), .01, .506, .069),
    ]:
        chips = np.clip((corrosion * .32 + relief + grit * .12 - .32) * 2.6, 0, 1)
        chips = (chips ** (1 - wear * 1.5)) * min(1, wear * 3.5)
        color = np.asarray(tint, dtype=np.float32) * (1 - .34 * grit[:, :, None])
        color = color * (1 - chips[:, :, None]) + rust * chips[:, :, None]
        if tag in ("tread", "rubber"):
            # Road dust clings to porous rubber. Flecks and wetter patches
            # break up highlights without a baked directional light source.
            rng = np.random.default_rng(173)
            flecks = np.clip(rng.normal(.04, .42, grit.shape) - .44, 0, 1)
            clay = np.clip((relief * 1.7 + flecks + grit * .67) - .09, 0, 1)
            color += clay[:, :, None] * [.176, .127, .079]
        if tag == "tank":
            chips = np.clip(chips * 2.26, 0, 1)
            color *= (1 - .42 * chips[:, :, None])
            color += (relief ** 1.15)[:, :, None] * [.09, .10, .13]
        roughness = gloss + .3 * grit + .28 * chips
        metal = shine * (1 - .65 * chips)
        normal = pitting * 2 - 1
        pores = .38 if tag in ("tread", "rubber") else .05
        normal[:, :, :2] *= (pores + wear * .44 + chips * .54)[:, :, None]
        normal /= np.maximum(np.linalg.norm(normal, axis=2, keepdims=True), .001)
        if tag in ("tread", "rubber"):
            roughness = road_rubber(tag, color, normal)
            metal = np.zeros_like(roughness)
        elif tag in ("alloy", "casting"):
            color, roughness, metal = burnish(tag, color, normal, roughness, metal)
        write(tag, "diff", color)
        write(tag, "rough", roughness)
        write(tag, "metal", metal)
        write(tag, "nor_gl", .5 + normal * .5)

    # Wet masonry and worn polished wood darken underneath the rain film.
    for tag, source, tint, scale in [
        ("wall", "brick_wall_006", (.78, .70, .66), .57),
        ("sill", "metal_plate_02", (.81, .83, .86), .52),
        ("floor", "worn_concrete_floor", (.69, .67, .64), .78),
        ("door", "black_painted_planks", (1.48, 1.26, 1.08), .68),
        ("bench", "wood_table_worn", (1.13, 1.10, 1.13), .85),
        ("seat", "brown_leather", (.79, .74, .68), .80),
    ]:
        diffuse = sample(source, "Diffuse", "RGB")
        if tag == "door":
            # Deep abrasions show the oak tone through the painted surface.
            scratches = np.clip((diffuse[:, :, 0] - .135) * 3.2, 0, .85)
            diffuse += scratches[:, :, None] * [.201, .081, .022]
        gloss = sample(source, "Rough", "L") * scale
        if tag == "bench":
            diffuse, gloss = abrade_bench(
                write, diffuse, gloss, sample(source, "nor_gl", "RGB"), rough
            )
        if tag == "floor":
            gloss = workshop_floor(write, gloss, sample(source, "nor_gl", "RGB"))
        diffuse *= np.asarray(tint, dtype=np.float32)
        if tag == "door":
            gloss = weather_door(diffuse, sample(source, "nor_gl", "RGB"))
        write(tag, "diff", diffuse)
        write(tag, "rough", gloss)

    rain_and_pegboard(write, rust, rough)
    label_texture(write, rust)
    turned_alloy(write)
    amber_optic(write)
    # A used cotton shop rag with a blue woven selvedge.
    y, x = np.indices((1024, 1024))
    weave = .035 * np.sin(.5 * np.pi * y) + .028 * np.cos(.5 * np.pi * x)
    stain = np.clip((rough - .34) * 1.9, 0, 1)
    fabric = np.array([.64, .582, .491]) - stain[:, :, None] * [.36, .31, .242]
    fabric += weave[:, :, None]
    stripes = (x < 15) | ((x > 21) & (x < 26))
    fabric[stripes] *= [.32, .52, .68]
    write("rag", "diff", fabric)
    # Closed, unlit reflector behind the fluted front optic. The lens mesh
    # supplies actual parallax and catches external specular lights.
    y, x = np.mgrid[-1:1:512j, -1:1:512j]
    r = np.hypot(x, y)
    ridges = np.cos(x * 56.5)
    split = np.where(y < .16, .56, .34)
    silver = .24 + .24 * ridges + .31 * np.cos(y * 27 + ridges + r * 5)
    iris = .12 + np.exp(-np.square((r - .54) * 6.4)) * .48
    mask = np.where(r < .83, .30 + .32 * silver + .34 * iris, .26 + .11 * ridges)
    mask *= split + .42 * np.exp(-np.square((y - .035 + .21 * x*x) * 20))
    write("lens", "diff", mask[:, :, None] * [1.58, 1.69, 1.74] + .039)


def amber_optic(write):
    """Moulded concentric and prismatic regions of an unlit amber indicator."""
    import numpy as np

    y, x = np.mgrid[1:-1:512j, -1:1:512j]
    radius = np.hypot(x, y)
    rings = np.cos(radius * np.pi * 15)
    ribs = np.cos(x * np.pi * 12)
    # Pressed diffuser in the lower half, a fresnel optic above it.
    diamonds = np.cos((x + y) * np.pi * 8) * np.cos((x - y) * np.pi * 8)
    relief = np.where(y < -.085, diamonds, .56 * rings + .44 * ribs)
    relief += .56 * np.exp(-np.square((radius - .913) * 71))
    edge = np.clip(1.15 - .42 * radius**3, .46, 1.)
    value = edge * (.653 + .12 * relief + .12 * np.exp(-np.square(2.8 * radius)))
    bounce = np.exp(-np.square((y + .469) * 3.76) - np.square(x * 1.32))
    color = value[:, :, None] * [.853, .489, .121]
    color += bounce[:, :, None] * [.253, .211, .058]
    write("indicator", "diff", color)
    write("indicator", "rough", .227 + .044 * relief)
    dy, dx = np.gradient(relief)
    n = np.stack((-dx, dy, np.full_like(dx, .526)), axis=2)
    n /= np.linalg.norm(n, axis=2, keepdims=True)
    write("indicator", "nor_gl", n * .5 + .5)


def workshop_floor(write, rough, normal):
    """Trowel marks, wet footprints of tyre blocks, and patches of drying oil."""
    import numpy as np
    from PIL import Image, ImageDraw
    from math import sin, cos, pi

    size = len(rough)
    rng = np.random.default_rng(4628)
    scratches = Image.new("L", (size, size))
    draw = ImageDraw.Draw(scratches)
    for _ in range(360):
        x, y = rng.integers(62, size - 62, size=2)
        angle = rng.uniform(-pi, pi)
        length = rng.uniform(12, 146)
        for _ in range(rng.integers(2, 7)):
            a, b = x + rng.normal(0, 6.), y + rng.normal(0, 6.)
            end = a + length * cos(angle), b + length * sin(angle)
            draw.line((a, b, *end), fill=int(rng.integers(40, 205)), width=int(rng.integers(1, 4)))
    scrape = np.asarray(scratches, dtype=np.float32) / 255.
    y, x = np.indices(rough.shape, dtype=np.float32)
    x *= 2.38 / size
    y = 2.38 * (1. - y / size)
    track = np.zeros_like(x)
    for x0, y0, slope, phase in [(.56, .633, .48, .14), (1.529, 1.48, .82, .55)]:
        d = y - y0
        offset = x - x0 - d * slope + .056 * d**2
        envelope = np.exp(-np.square((d + .26) / .312))
        envelope *= np.clip(y * 10, 0, 1)
        centre = np.exp(-np.square(offset / .052)**2)
        chevron = np.cos((d - np.abs(offset) * .496 + phase) * 181.)
        blocks = np.clip(.70 + .62 * chevron, .08, 1)
        track += centre * blocks * envelope
    damp = np.zeros_like(x)
    for _ in range(31):
        a, b = rng.uniform(.2, 2.18, size=2)
        u, v = rng.uniform(.041, .241, size=2)
        damp += np.exp(-np.square((x - a) / u) - np.square((y - b) / v))
    grain = rng.normal(0, .058, rough.shape).astype(np.float32)
    pits = np.clip((grain - .064) * 1.17, 0, 1)
    relief = grain * .48 - .282 * scrape - .255 * track - .85 * pits
    dy, dx = np.gradient(relief)
    n = normal * 2. - 1.
    n[:, :, 0] -= dx
    n[:, :, 1] += dy
    n /= np.maximum(np.linalg.norm(n, axis=2, keepdims=True), .001)
    write("floor", "nor_gl", n * .5 + .5)
    wet = np.clip((damp - .32 + grain * 1.44) * 1.28, 0, 1)
    return np.clip(rough + grain + .224 * scrape - .239 * track - .137 * wet, .16, .965)


def turned_alloy(write):
    """Fine lathe marks on the clutch cover have their own radial UVs."""
    import numpy as np

    rng = np.random.default_rng(712)
    y, x = np.mgrid[1:-1:768j, -1:1:768j]
    radius = np.sqrt(x*x + y*y) + 1e-5
    # Tangential cutting marks with subtle radial runout and irregular pitch.
    distance = 113 * radius + .105 * np.sin(x * 11 + y * 4)
    rings = np.sin(distance * np.pi * 2)
    rings += .64 * np.sin((1.437 * distance + .25) * np.pi * 2)
    chatter = rng.normal(0., .012, rings.shape)
    value = .716 + .018 * rings + .015 * np.cos(radius * 26) + chatter
    write("lathe", "diff", value[:, :, None] * [1.02, 1., .966])
    write("lathe", "rough", .303 + .034 * rings + .028 * np.cos(radius * 41) + 1.6 * chatter)
    bend = (.048 * rings + 1.8 * chatter) / radius
    normal = np.stack((bend * x, bend * y, np.ones_like(x)), axis=2)
    normal /= np.linalg.norm(normal, axis=2, keepdims=True)
    write("lathe", "nor_gl", .5 + .5 * normal)


def abrade_bench(write, diffuse, rough, normal, grain):
    import numpy as np
    from PIL import Image, ImageDraw
    from math import cos, sin

    scratches = Image.new("L", (2048, 2048))
    rings = Image.new("L", scratches.size)
    marks, oils = ImageDraw.Draw(scratches), ImageDraw.Draw(rings)
    rng = np.random.default_rng(1923)
    for i in range(2950):
        x, y = rng.integers(0, 2048, size=2)
        length = rng.exponential(34.)
        angle = rng.normal(0, .39) if i < 1900 else rng.uniform(0, 3.14)
        marks.line((x, y, x + length * cos(angle), y + length * sin(angle)),
                   fill=int(rng.integers(70, 239)), width=int(rng.integers(1, 4)))
    for i in range(22):
        x, y = rng.integers(160, 1880, size=2)
        radius = rng.integers(68, 144)
        oils.ellipse((x - radius, y - radius, x + radius, y + radius),
                     fill=int(rng.integers(8, 143)), outline=203, width=int(rng.integers(2, 6)))
    cut = np.asarray(scratches, dtype=np.float32) / 255
    patina = np.tile(grain, (2, 2))
    stain = np.asarray(rings, dtype=np.float32) / 255 * patina
    diffuse *= (.72 + .56 * patina - .63 * stain)[:, :, None]
    diffuse += cut[:, :, None] * [.246, .192, .133]
    rough = rough + cut * .29 - .44 * stain
    dy, dx = np.gradient(cut)
    normal[:, :, 0] += .51 * dx
    normal[:, :, 1] -= .51 * dy
    write("bench", "nor_gl", normal)
    return diffuse, rough


def rain_and_pegboard(write, rust, rough):
    """One seamless square metre of rain beads, plus a quarter-metre peg tile."""
    import numpy as np

    rng = np.random.default_rng(590)
    size = 1024
    height = np.zeros((size, size), dtype=np.float32)
    for drop in range(3400):
        x, y = rng.integers(0, size, size=2)
        width = rng.uniform(1.5, 5.3) if drop < 440 else rng.uniform(.6, 2.18)
        length = width * rng.uniform(1, 1.75)
        trail = rng.uniform(15, 100) if drop < 90 else .1
        dy, dx = np.mgrid[-int(length + trail + 2):int(length + 3), -8:9]
        q = dx / width
        bead = np.sqrt(np.clip(1 - q * q - (dy / length) ** 2, 0, 1))
        tail = (1 + dy / trail) * np.exp(-np.square(q * 2.85 + np.sin(.2 * dy)))
        value = np.maximum(bead, .38 * np.where(dy < 0, tail, 0)) * width
        ix = ((dy + y) % size, (dx + x) % size)
        height[ix] = np.maximum(height[ix], value)
    normal = np.stack((
        np.roll(height, 1, 1) - np.roll(height, -1, 1),
        np.roll(height, -1, 0) - np.roll(height, 1, 0),
        np.ones_like(height) * 1.26,
    ), axis=2)
    normal /= np.linalg.norm(normal, axis=2, keepdims=True)
    # Dust dries around each bead. Faint vertical streaks follow water
    # draining out of the upper window channels.
    tracks = np.zeros_like(height)
    for i in range(219):
        start, column = rng.integers(0, size, size=2)
        length = rng.integers(63, 550)
        y, x = np.mgrid[0:length, -15:16]
        radius = rng.uniform(1.8, 6.2)
        streak = np.sin(np.pi * y / length) * np.exp(-((x + np.sin(y / 48)) / radius)**2)
        tracks[(y + start) % size, (x + column) % size] += streak * rng.uniform(.2, .89)
    tracks = np.clip(tracks, 0., 1.)
    residue = np.clip(.73 * tracks + .38 * np.maximum(0., rough - .36), 0., 1.)
    edges = np.linalg.norm(normal[:, :, :2], axis=2)
    tint = (1. - .32 * residue - .58 * edges)[:, :, None] * [.774, .812, .84]
    tint += np.clip(normal[:, :, 1], 0, 1)[:, :, None] * [.54, .49, .42]
    write("rain", "diff", tint)
    write("rain", "nor_gl", .5 + .5 * normal)
    write("rain", "rough", np.clip(.117 - height * .07 + .42 * residue, .038, .495))

    y, x = np.indices((size, size))
    # Sixteen 32 mm centres. A shadowed centre and punched, burnished edge.
    radius = np.hypot((x % 64) - 31.5, (y % 64) - 31.5)
    edge = np.exp(-np.square((radius - 12) * .7))
    base = np.clip((radius - 9) * .65, .045, 1) + .25 * edge
    base += rng.normal(0, .057, radius.shape)
    tint = .348 * rust + [.195, .145, .093]
    write("peg", "diff", base[:, :, None] * tint)
    write("peg", "rough", np.clip(rough - edge * .35, .19, .95))
    gradient = np.gradient(base)
    normal = np.stack((-gradient[1], gradient[0], np.ones_like(base)), axis=2)
    normal /= np.linalg.norm(normal, axis=2, keepdims=True)
    write("peg", "nor_gl", .5 + .5 * normal)


def label_texture(write, rust):
    """Unbranded worn paper bands for oil and grease cans."""
    import numpy as np
    from PIL import Image, ImageDraw, ImageFont

    label = Image.new("RGB", (1024, 512), (178, 159, 115))
    draw = ImageDraw.Draw(label)
    for index, (heading, grade, stripe) in enumerate([
        ("MOTOR OIL", "SAE 40", (113, 40, 23)),
        ("GEAR OIL", "EP 90", (30, 53, 65)),
        ("GREASE", "No. 2", (55, 65, 36)),
        ("ENAMEL", "No. 16", (90, 56, 28)),
    ]):
        y = index * 128
        draw.rectangle((0, y + 3, 1023, y + 8), fill=stripe)
        draw.rectangle((0, y + 119, 1023, y + 124), fill=stripe)
        draw.rectangle((0, y + 16, 1023, y + 72), fill=stripe)
        for x in (128, 384, 640, 896):
            draw.text((x, y + 46), heading, font=ImageFont.load_default(size=31),
                      anchor="mm", fill=(197, 174, 131))
            draw.text((x, y + 95), grade, font=ImageFont.load_default(size=26),
                      anchor="mm", fill=stripe)
    color = np.asarray(label, dtype=np.float32) / 255.
    patina = rust[:512]
    damage = np.clip(.25 + 2.35 * (patina[:, :, 0] - .36), .1, 1.)[:, :, None]
    write("tins", "diff", (1 - damage) * color + damage * patina)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="Verify local inputs without downloading")
    args = parser.parse_args()
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(partial(fetch, offline=args.offline), [*MODELS, *TEXTURES]))
    prepare()
    print("Workshop PBR inputs verified and prepared.", flush=True)
    blender = os.environ.get("BLENDER") or shutil.which("blender")
    if not blender:
        raise RuntimeError("Set BLENDER to the Blender executable or put blender on PATH.")
    subprocess.run([
        blender, "--factory-startup", "-noaudio", "-b", "--disable-autoexec",
        "--python-exit-code", "1", "--python", str(Path(__file__).with_name("shop_tools.py")),
    ], check=True)


if __name__ == "__main__":
    main()
