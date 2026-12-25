"""生成共享局部网格、同名、同材质的两个自发光实例，检查预览、增量光追及无窗 AOV。
仓库根目录运行 python tools/check_mesh_instances.py，需要 Pillow、numpy、OpenEXR。
"""

import io
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time

import numpy as np
from PIL import Image


def texture(dds):
    # 左红右绿；DDS 用纯色 BC1 块直接编码，没有备用 PNG 可供静默回退。
    if dds:
        h = [0] * 32
        h[:6] = [0x20534444, 124, 0x81007, 16, 16, 128]
        h[19:22] = [32, 4, 0x31545844]
        h[27] = 0x1000
        row = b"".join(struct.pack("<HHI", c, 0, 0) * 2 for c in [0xF800, 0x07E0])
        return struct.pack("<32I", *h) + row * 4
    image = Image.new("RGB", (16, 16), (255, 0, 0))
    image.paste((0, 255, 0), (8, 0, 16, 16))
    buf = io.BytesIO()
    image.save(buf, format="PNG")
    return buf.getvalue()


def fixture(root, dds=False, *, separate=False):
    positions = [-.5, -.5, 0, .5, -.5, 0, .5, .5, 0, -.5, .5, 0]
    uv = [0, 1, 1, 1, 1, 0, 0, 0]
    pixels = texture(dds)
    data = struct.pack("<32f6H", *positions, *([0, 0, 1] * 4), *uv, 0, 1, 2, 0, 2, 3) + pixels
    views = [(0, 48), (48, 48), (96, 32), (128, 12), (140, len(pixels))]
    scene = {
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, 1]}],
        "nodes": [dict(name="twin", mesh=0, translation=[x, 0, 0]) for x in [-.9, .9]],
        "meshes": [{"primitives": [dict(indices=3, material=0,
                    attributes=dict(POSITION=0, NORMAL=1, TEXCOORD_0=2))]}],
        "materials": [dict(name="bars", doubleSided=True, emissiveFactor=[1, 1, 1],
                           emissiveTexture={"index": 0}, pbrMetallicRoughness=dict(
                               baseColorTexture={"index": 0}, metallicFactor=0))],
        "textures": [{"source": 0}],
        "images": [dict(bufferView=4, mimeType="image/png")],
        "buffers": [dict(byteLength=len(data))],
        "bufferViews": [dict(buffer=0, byteOffset=o, byteLength=n) for o, n in views],
        "accessors": [
            dict(bufferView=0, componentType=5126, type="VEC3", count=4,
                 min=[-.5, -.5, 0], max=[.5, .5, 0]),
            dict(bufferView=1, componentType=5126, type="VEC3", count=4),
            dict(bufferView=2, componentType=5126, type="VEC2", count=4),
            dict(bufferView=3, componentType=5123, type="SCALAR", count=6),
        ],
    }
    if separate:
        # 两个右侧实例共享一个待刷槽，左侧保留原贴图。
        scene["materials"].append(dict(name="蓝色目标", doubleSided=True, emissiveFactor=[0, 0, 1],
                                       pbrMetallicRoughness=dict(baseColorFactor=[0, 0, 1, 1], metallicFactor=0)))
        part = scene["meshes"][0]["primitives"][0]
        scene["meshes"].append({"primitives": [dict(part, material=1)]})
        scene["nodes"][1:] = [dict(name="目标", mesh=1, translation=[.9, y, 0], scale=[1, .44, 1])
                              for y in [-.28, .28]]
        scene["scenes"][0]["nodes"].append(2)
    if dds:
        ext = "MSFT_texture_dds"
        scene["extensionsUsed"] = scene["extensionsRequired"] = [ext]
        scene["images"][0]["mimeType"] = "image/vnd-ms.dds"
        scene["textures"] = [{"extensions": {ext: {"source": 0}}}]
    header = json.dumps(scene).encode()
    header += b" " * (-len(header) % 4)
    data += bytes(-len(data) % 4)
    path = root / (("双槽-" if separate else "") + ("dds.glb" if dds else "png.glb"))
    path.write_bytes(struct.pack("<4sIIII", b"glTF", 2, 28 + len(header) + len(data),
                                 len(header), 0x4E4F534A) + header
                     + struct.pack("<II", len(data), 0x004E4942) + data)
    return path


def areas(image):
    # 每个半屏单独统计两个色条的面积，排除背景、白色反光和降噪边缘。
    r, g, b = np.asarray(image, dtype=np.float32).transpose(2, 0, 1)[:3]
    masks = [(r > 70) & (r > 1.6 * np.maximum(g, b)),
             (g > 70) & (g > 1.6 * np.maximum(r, b))]
    return np.array([[part.sum() for part in np.hsplit(m[:, :m.shape[1] // 2 * 2], 2)]
                     for m in masks])


def compare(stage, original, moved, repeated):
    a, b, c = map(areas, [original, moved, repeated])
    print(stage, "original", a.tolist(), "moved", b.tolist(), "redo", c.tolist(), flush=True)
    assert a.min() > original.height ** 2 * .012, a
    # 一侧的两个色条一同消失；另一侧的投影面积只容许少量采样噪声。
    for counts in (b, c):
        assert (counts[:, 0] < a[:, 0] * .015).all(), counts
        np.testing.assert_allclose(counts[:, 1], a[:, 1], rtol=.035)


def interactive(model):
    from viewer_client import Viewer

    with Viewer(model) as v:
        s = v.wait(lambda s: s["document"] is not None)
        d = s["document"]
        print(model.name, "before_rt", not s["rt"], flush=True)
        v.call("viewer_render_mode", document=d, rt=False)
        # 抵消自动取景的偏航和俯仰，使两个半屏的期望面积相等。
        v.call("camera_orbit", dx=.45 / .006, dy=-.25 / .006)
        nodes = v.call("transform_list")["nodes"]
        twins = sorted([n for n in nodes if n["kind"] != "camera"], key=lambda n: n["position"][0])
        assert len(twins) == 2 and twins[0]["entity"] != twins[1]["entity"], twins
        left = twins[0]["entity"]
        for _ in range(60):
            original = v.capture()
            if areas(original).min() > 100:
                break
            time.sleep(.05)
        v.call("transform_translate", document=d, entity=left, position=[-10, 0, 0])
        moved = v.capture()
        v.call("transform_history", document=d, redo=False)
        assert v.capture().tobytes() == original.tobytes()
        v.call("transform_history", document=d, redo=True)
        repeated = v.capture()
        assert moved.tobytes() == repeated.tobytes()
        compare("raster", original, moved, repeated)
        for _ in range(250):
            s = v.call("viewer_snapshot")
            assert not s["raster_only"] and not s["rt"], s
            try:
                if v.call("viewer_render_mode", document=d, rt=True)["rt"]:
                    break
            except ValueError:
                time.sleep(.2)
        else:
            raise AssertionError("光追未就绪")
        frames = [v.frame()]
        for redo in (False, True):
            status = v.call("transform_history", document=d, redo=redo)
            assert status["updated"] == 1 and not status["rebuilt"], status
            frames.append(v.frame())
        compare("rt", frames[1], frames[0], frames[2])


def headless(model):
    import OpenEXR

    name = model.stem + "-black"
    subprocess.run([sys.executable, "tools/render-frame.py", model, model.parent, name,
                    "--width", "320", "--height", "160", "--frames", "8", "--signals",
                    "--eye", "0", "0", "3", "--target", "0", "0", "0", "--uniform-sky", "0"],
                   check=True, stdout=subprocess.DEVNULL, timeout=120)
    for channel in ("emission", "linear"):
        image = OpenEXR.File(str(model.parent / name / (channel + ".exr")))
        rgb = image.channels()["RGB"].pixels
        assert rgb.shape == (160, 320, 3) and np.isfinite(rgb).all()
        # 两个中心在 x≈102、218。避开滤波边界，在两条纹理内部和两实例间隙取样。
        values = [rgb[76:84, x-3:x+3].mean(axis=(0, 1)) for x in (86, 118, 160, 202, 234)]
        print(model.name, channel, np.round(values, 4).tolist(), flush=True)
        np.testing.assert_allclose(values, np.eye(3)[[0, 1, 2, 0, 1]] * [[1], [1], [0], [1], [1]], atol=.035)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="target") as folder:
        for use_dds in [False, True]:
            model = fixture(Path(folder).resolve(), use_dds)
            interactive(model)
            headless(model)
