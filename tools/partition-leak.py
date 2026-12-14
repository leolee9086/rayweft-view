"""双隔间天空漏光审计，读取原始线性 Film；研究依赖不进入产品。"""
import argparse
import json
import os
from pathlib import Path
import subprocess

import numpy as np
import OpenEXR
from PIL import Image


def fixture(root):
    # 针孔位于隔板前缘和封墙交线。两室仅共享零面积边界，不存在连接两室的非零通量。
    points = []
    def quad(o, u, v):
        points.extend((o-u-v, o+u-v, o+u+v, o-u-v, o+u+v, o-u+v))

    x, y, z = np.eye(3)
    quad(-3*z, 3*x, 2*y)  # 后墙
    quad(0*z, 3*x, 2*y)   # 针孔所在封墙
    quad(-2*y-1.5*z, 3*x, 1.5*z)
    for i in (-3, 0, 3):
        quad(i*x-1.5*z, 2*y, 1.5*z)
    quad(1.5*x+2*y-1.5*z, 1.5*x, 1.5*z)  # 右室封顶，左室敞顶
    data = np.asarray(points, dtype="<f4").tobytes()
    (root / "room.bin").write_bytes(data)
    mat = {"doubleSided": True, "extensions": {"KHR_materials_pbrSpecularGlossiness": {
        "diffuseFactor": [0.72, 0.72, 0.72, 1], "specularFactor": [0, 0, 0], "glossinessFactor": 0}}}
    model = {"asset": {"version": "2.0"}, "extensionsUsed": ["KHR_materials_pbrSpecularGlossiness"],
             "buffers": [{"uri":"room.bin", "byteLength":len(data)}],
             "bufferViews": [{"buffer":0, "byteLength":len(data)}],
             "accessors": [{"bufferView":0, "componentType":5126, "count":len(points),
                            "type":"VEC3", "min":[-3,-2,-3], "max":[3,2,0]}],
             "materials":[mat], "meshes":[{"primitives":[{"attributes":{"POSITION":0}, "material":0}]}],
             "nodes":[{"mesh":0}], "scenes":[{"nodes":[0]}], "scene":0}
    (root / "room.gltf").write_text(json.dumps(model))


def measure(folder, inside):
    rgb = OpenEXR.File(str(folder / "sample-mean.exr")).channels()["RGB"].pixels
    if not np.isfinite(rgb).all():
        raise ValueError("非有限辐亮度")
    lum = rgb @ [0.2126, 0.7152, 0.0722]
    if inside:
        return rgb, dict(dark=float(lum.mean()), peak=float(lum.max()))
    # 排除投影边界混合像素和画面边缘，只取后墙。
    mid = lum.shape[1] // 2
    wall = lum[16:-16]
    dark = wall[:, mid+2:-16]
    bright = wall[:, 16:mid-2]
    scale = float(bright.mean())
    if scale < 0.05:
        raise ValueError("亮室未受光，无法验证遮挡")
    stats = dict(lit=scale, dark=float(dark.mean()), edge=float(wall[:,mid+2:mid+10].mean()),
                 far=float(wall[:,mid+32:-16].mean()), peak=float(dark.max()),
                 p99=float(np.quantile(dark,0.99)), ratio=float(dark.mean()/scale))
    return rgb, stats


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--exe", type=Path, default=Path("target/release/rayweft-view.exe"))
    args = parser.parse_args()
    root = args.out.resolve()
    root.mkdir(parents=True, exist_ok=False)
    fixture(root)
    results, images = {}, []
    # 共面针孔只用于暴露主射线自相交，不可用来判定间接照明缓存泄漏。
    for name, cache, reuse, depth in [
        ("direct",0,0,1),("paths",0,0,8),("cache",1,0,8),("default",1,1,8),
        ("inside-1",1,1,1),("inside-path-8",0,0,8),("inside-8",1,1,8),
    ]:
        env = os.environ.copy()
        for k in ["THREERT_CACHE","THREERT_INDIRECT_REUSE","THREERT_ADAPTIVE_INDIRECT","THREERT_APPROX"]:
            env.pop(k,None)
        if not cache:
            env["THREERT_CACHE"] = "0"
        if not reuse:
            env.update(THREERT_INDIRECT_REUSE="0", THREERT_ADAPTIVE_INDIRECT="0")
        cmd = [str(args.exe.resolve()), "--render", str(root/"room.gltf"), str(root), name]
        inside = name.startswith("inside-")
        camera = ("--eye 1.5 0 -1 --target 1.5 0 -3 --vertical-fov 50" if inside else
                  "--eye 0 0 0 --target 0 0 -1 --vertical-fov 60")
        cmd += camera.split()
        cmd += f"--width 256 --height 160 --uniform-sky 1 --frames 512 --bounce-cap {depth} --sample-stats --no-fast-bounce".split()
        subprocess.run(cmd, env=env, check=True, stdout=subprocess.DEVNULL)
        rgb, stats = measure(root/name, inside)
        print(name, stats, flush=True)
        results[name] = stats
        if not inside:
            images.append(rgb)
    (root/"stats.json").write_text(json.dumps(results,indent=2))
    # 各组使用完全相同的转换，无降噪和自动曝光。
    linear = np.clip(np.vstack(images),0,1)
    srgb = np.where(linear <= 0.0031308,12.92*linear,1.055*linear**(1/2.4)-0.055)
    Image.fromarray(np.rint(255*srgb).astype(np.uint8)).save(root/"panels.png")
    # 只对物理零值的一跳设门槛。多跳缓存串光单独报告，不能混进首段裁剪验收。
    for key in ("direct", "inside-1"):
        if results[key]["peak"] > 1e-6:
            raise ValueError(f"{key} 暗室直接光不为零：{results[key]}")
    # 暗侧必须低于亮侧万分之一；独立检查亮侧，避免整体变暗造成假通过。
    for key in ("cache", "default"):
        if results[key]["ratio"] > 1e-4:
            raise ValueError(f"{key} 跨隔墙污染：{results[key]}")
        if abs(results[key]["lit"] / results["paths"]["lit"] - 1) > 0.02:
            raise ValueError(f"{key} 亮侧与显式八跳偏差超过 2%")


if __name__ == "__main__":
    main()
