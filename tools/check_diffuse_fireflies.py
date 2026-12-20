"""在 RTX 上对比旧版和当前窗口重建。无需外部模型。
仓库根目录运行 python tools/check_diffuse_fireflies.py --baseline 旧版可执行文件
需要 numpy、Pillow、OpenEXR 和 scipy。可用 --reference 8192 增加独立种子原生对照。
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

import numpy as np
import OpenEXR
from PIL import Image
from scipy import ndimage as nd


def fixture(root, *, metal=False):
    scene = dict(asset={"version": "2.0"}, scene=0, scenes=[{"nodes": [0]}],
                 nodes=[dict(mesh=0)], meshes=[dict(primitives=[])],
                 extensionsUsed=["KHR_materials_transmission", "KHR_materials_emissive_strength"],
                 buffers=[], bufferViews=[], accessors=[], materials=[])
    data = bytearray()

    def vec3(values):
        a = np.asarray(values, dtype="<f4").reshape(-1, 3)
        i = len(scene["accessors"])
        scene["bufferViews"].append(dict(buffer=0, byteOffset=len(data), byteLength=a.nbytes))
        data.extend(a.tobytes())
        scene["accessors"].append(dict(bufferView=i, componentType=5126, type="VEC3",
                                       count=len(a), min=a.min(0).tolist(), max=a.max(0).tolist()))
        return i

    def surface(points, normals, rgb, roughness, metalness=0, **material):
        m = len(scene["materials"])
        scene["materials"].append(dict(doubleSided=True, pbrMetallicRoughness=dict(
            baseColorFactor=[*rgb, 1], metallicFactor=metalness, roughnessFactor=roughness), **material))
        scene["meshes"][0]["primitives"].append(dict(material=m, attributes=dict(
            POSITION=vec3(points), NORMAL=vec3(normals))))

    # 解析曲面和法线，照明变化与折痕细节都可在固定位置检查。
    x, y = np.meshgrid(np.linspace(-2, 2, 161), np.linspace(-1, 1, 41))
    t = 8 * x + 1.8 * np.sin(y * 3)
    z = 0.09 * np.sin(t)
    normal = np.stack([-0.72 * np.cos(t), -0.486 * np.cos(t) * np.cos(y * 3), np.ones_like(t)], -1)
    normal /= np.linalg.norm(normal, axis=-1, keepdims=True)
    corners = np.arange(x.size).reshape(x.shape)[:-1, :-1, None]
    faces = (corners + [0, 1, 162, 0, 162, 161]).ravel()
    surface(np.stack([x, y, z], -1).reshape(-1, 3)[faces], normal.reshape(-1, 3)[faces],
            [.36, .25, .24], .92)

    def panel(x, y, z, h):
        return [(x + h * i, y + h * j, z) for i, j in
                [(-1, -1), (-1, 1), (1, 1), (-1, -1), (1, 1), (1, -1)]]

    surface(panel(.44, .25, .78, .24), [(0, 0, -1)] * 6, [1, 1, 1], .18,
            extensions={"KHR_materials_transmission": {"transmissionFactor": 1}})
    surface(panel(.44, .25, .82, .018), [(0, 0, -1)] * 6, [0, 0, 0], 1,
            emissiveFactor=[1, .7, .36],
            extensions={"KHR_materials_emissive_strength": {"emissiveStrength": 150}})
    if metal:
        # 解析抛光金属球，位于玻璃与小灯的左侧，反射环境并遮挡部分曲面。
        # 两极合并为单一顶点方向，剔除退化三角形。
        az, lat = np.meshgrid(np.linspace(0, 2*np.pi, 129), np.linspace(-np.pi/2, np.pi/2, 65))
        unit = np.stack([np.cos(az)*np.cos(lat), np.sin(lat), np.sin(az)*np.cos(lat)], -1)
        unit[0, :] = [0, -1, 0]
        unit[-1, :] = [0, 1, 0]
        unit[:, -1] = unit[:, 0]
        ids = np.arange(az.size).reshape(az.shape)[:-1, :-1, None]
        tri = unit.reshape(-1, 3)[ids + [0, 129, 130, 0, 130, 1]].reshape(-1, 3, 3)
        a, b, c = tri.transpose(1, 0, 2)
        n = tri[np.linalg.norm(np.cross(b-a, c-a), axis=1) > 0].reshape(-1, 3)
        surface(n*.29 + [-.46, .08, .51], n, [.9, .7, .42], .15, metalness=1)
    scene["buffers"].append(dict(uri="fold.bin", byteLength=len(data)))
    (root / "fold.bin").write_bytes(data)
    path = root / "fold.gltf"
    path.write_text(json.dumps(scene), encoding="utf-8")
    return path


def render(exe, scene, name, frames, reference=False):
    # 同机位同种子。独立种子仅用于高采样参考，原始均值不经过显示降噪。
    command = [exe, "--render", scene, scene.parent, name, "--width", "480", "--height", "320",
               "--frames", str(frames), "--eye", "0", "0", "2.5", "--target", "0", "0", "0",
               "--vertical-fov", "40", "--uniform-sky", "0.095"]
    if reference:
        command.append("--sample-stats")
    seed = 854217 if reference else 0x5EED
    subprocess.run(command, env=dict(os.environ, THREERT_SEED=str(seed)), check=True,
                   stdout=subprocess.DEVNULL)
    out = scene.parent / name
    meta = json.loads((out / "result.json").read_text(encoding="utf-8"))
    assert meta["seed"] == seed and meta["frames"] == frames, meta
    f = "sample-mean.exr" if reference else "linear.exr"
    data = OpenEXR.File(str(out / f)).channels()["RGB"].pixels.astype(np.float32)
    y = np.float32([.2126, .7152, .0722])
    if reference:
        return data @ y, None
    colour = np.asarray(Image.open(out / "display.png").convert("RGB"), dtype=np.float32)
    return data @ y, colour @ y


def check(args, root):
    scene = fixture(root)
    y, x = np.mgrid[:320, :480]
    mask = (x > 6) & (x < 474) & (y > 6) & (y < 314)
    mask &= ~((x > 272) & (x < 433) & (y > 18) & (y < 175))
    bulb = (x - 352)**2 + (y - 95)**2 < 7**2
    ref = None
    if args.reference:
        ref, _ = render(args.baseline, scene, "reference", args.reference, True)
        print("参考均值", ref[mask].mean())

    def measure(exe, name):
        linear, display = render(exe, scene, name, 128)
        assert np.isfinite(linear).all()
        # 显示图统计高于局部平滑值 5 灰阶的峰，线性数据单独检查光量和误差。
        residual = display - nd.gaussian_filter(display, 3.)
        peaks = np.count_nonzero(mask & (display == nd.maximum_filter(display, 5)) & (residual > 5))
        error = None if ref is None else abs(ref[mask] - linear[mask]).mean()
        result = (peaks, linear[mask].mean(), linear[bulb].mean(), error)
        print(name, "亮峰、曲面均值、灯芯均值、对照误差", *result)
        return result

    base = measure(args.baseline, "baseline")
    changed = measure(args.exe, "changed")
    assert base[0] > 50 and changed[0] < base[0] * .25, (base, changed)
    np.testing.assert_allclose(changed[1], base[1], rtol=.02)
    np.testing.assert_allclose(changed[2], base[2], rtol=.005)
    if ref is not None:
        assert changed[3] < base[3] and abs(changed[1] - ref[mask].mean()) <= abs(base[1] - ref[mask].mean())
    print("diffuse_fireflies_ok")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--exe", default=Path("target/release/rayweft-view.exe"), type=Path)
    parser.add_argument("--reference", type=int, default=0)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir="target") as tmp:
        check(args, Path(tmp).resolve())
