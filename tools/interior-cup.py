# /// script
# dependencies = ["numpy", "OpenEXR", "trimesh", "scipy"]
# ///
"""曲面杯：匹配折射率时逐像素验有限圆柱弦长；真实折射率时验白炉。"""
import argparse
import json
import subprocess
from pathlib import Path

import numpy as np
import OpenEXR
import trimesh


SIZE = 512
EYE = np.array([0., .12, .32])
FOV = 28
GLASS = [(0,-60), (44,-60), (44,60), (40,60), (40,-52), (0,-52)]
WATER = [(0,-53), (41,-53), (41,25), (0,25)]


def fixture(root, filled, furnace):
    meshes, materials, views, attrs = [], [], [], []
    data = bytearray()

    def add(arr):
        scalar = arr.ndim == 1
        arr = np.ascontiguousarray(arr, dtype="<u4" if scalar else "<f4")
        views.append(dict(buffer=0, byteOffset=len(data), byteLength=arr.nbytes))
        data.extend(arr.tobytes())
        attrs.append(dict(bufferView=len(views)-1, count=len(arr), type="SCALAR" if scalar else "VEC3",
                          componentType=5125 if scalar else 5126, min=np.atleast_1d(arr.min(0)).tolist(),
                          max=np.atleast_1d(arr.max(0)).tolist()))
        return len(attrs)-1

    for i, profile in enumerate([GLASS, WATER] if filled else [GLASS]):
        # 毫米截面绕轴旋转。杯底、外壁、杯沿、内壁是同一个连通壳。
        mesh = trimesh.creation.revolve(np.array(profile)*.001, sections=512)
        assert mesh.is_volume and mesh.body_count == 1
        # Z 向上转为 Y 向上，保持右手系。平面法线排除跨杯沿插值。
        pos = mesh.triangles.reshape(-1, 3)[:, [0,2,1]] * [1,1,-1]
        normals = np.repeat(mesh.face_normals[:, [0,2,1]],3,axis=0) * [1,1,-1]
        fields = dict(POSITION=add(pos), NORMAL=add(normals))
        meshes.append(dict(primitives=[dict(attributes=fields, indices=add(np.arange(len(pos))), material=i)]))
        rates = ([0,80,0], [0,0,12])[i]
        ext = {"KHR_materials_volume": dict(thicknessFactor=.004 if i == 0 else .08),
               "KHR_materials_transmission": dict(transmissionFactor=1),
               "KHR_materials_ior": dict(ior=[1.52,1.333][i] if furnace else 1.),
               "RAYWEFT_interior": dict(absorption=[0]*3 if furnace else rates,
                                         scattering=[0]*3, g=0, priority=i+1)}
        materials.append(dict(doubleSided=True, extensions=ext,
                              pbrMetallicRoughness=dict(metallicFactor=0, roughnessFactor=0)))
    (root/"cup.bin").write_bytes(data)
    model = dict(asset=dict(version="2.0"), scene=0, scenes=[dict(nodes=list(range(len(meshes))))],
                 nodes=[dict(mesh=i) for i in range(len(meshes))], buffers=[dict(uri="cup.bin", byteLength=len(data))],
                 meshes=meshes, materials=materials, extensionsUsed=list(ext), bufferViews=views, accessors=attrs)
    path = root/"cup.gltf"
    path.write_text(json.dumps(model), encoding="utf-8")
    return path


def chords(filled):
    # 与离散三角形无关的有限圆柱交区间。摄像机正对原点，所有射线朝下。
    f = -EYE/np.linalg.norm(EYE)
    x = np.array([1.,0.,0.])
    y = np.cross(x, f)
    uv = ((np.arange(SIZE)+.5)*2/SIZE-1)*np.tan(np.deg2rad(FOV/2))
    d = f + uv[None,:,None]*x - uv[:,None,None]*y
    d /= np.linalg.norm(d,axis=2,keepdims=True)
    dx, dy, dz = d.transpose(2,0,1)
    assert dy.max()<0
    a = dx*dx+dz*dz
    b = EYE[2]*dz

    def length(radius, lower, upper):
        root = np.sqrt(np.maximum(0,b*b-a*(EYE[2]**2-radius**2)))
        enter = np.maximum((-b-root)/a,(upper-EYE[1])/dy)
        leave = np.minimum((-b+root)/a,(lower-EYE[1])/dy)
        return np.maximum(0,leave-enter)
    wall = length(.044,-.060,.060)-length(.040,-.052,.060)
    water = length(.040,-.052,.025) if filled else np.zeros_like(wall)
    return np.stack([np.ones_like(wall), np.exp(-80*wall), np.exp(-12*water)],axis=2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--measure-only", action="store_true", help="只读已有线性输出")
    args = parser.parse_args()
    if not args.measure_only:
        args.out.mkdir(parents=True, exist_ok=False)
    failures = []
    for furnace in [False, True]:
        for filled in [False, True]:
            name = ("furnace" if furnace else "chord") + ("-water" if filled else "-empty")
            root = args.out/name
            if not args.measure_only:
                root.mkdir()
                fixture(root, filled, furnace)
            model = root/"cup.gltf"
            cmd = [str(args.exe), "--render", str(model), str(root), "image", "--eye", *map(str,EYE),
                   "--target", "0", "0", "0", "--vertical-fov", str(FOV), "--width", str(SIZE),
                   "--height", str(SIZE), "--frames", "128" if furnace else "32"]
            cmd += "--uniform-sky 1 --sample-stats --sample-interfaces --no-fast-bounce --transmission-budget 16 --bounce-cap 8".split()
            if not args.measure_only:
                subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
            ref = chords(filled)
            # 只统计被杯体覆盖的像素，不用大面积背景冲淡误差。
            mask = ref[...,1] < .99999
            with OpenEXR.File(str(root/"image/sample-mean.exr")) as image:
                rgb = image.channels()["RGB"].pixels
                assert rgb.shape == ref.shape and np.isfinite(rgb).all()
                diff = rgb[mask] - (1. if furnace else ref[mask])
                bias = diff.mean(0, dtype=float)
                mae = np.abs(diff).mean(0,dtype=float)
                # 无吸收红通道：全图查异常，不让平均值掩盖漏交或高权重长尾。
                red = rgb[...,0].astype(float)
                squared = (red-1)**2
                y, x = np.unravel_index(squared.argmax(), squared.shape)
                total = squared.sum()
                share = squared[y,x]/total if total else 0.
                print(name, "red RMSE", np.sqrt(squared.mean()), "worst x,y", x, y,
                      "value", red[y,x], "fraction of SSE", share, flush=True)
                if not furnace and squared.max() > 1e-8:
                    failures.append(f"{name}: lossless channel ({(squared>1e-8).sum()} pixels)")
                print(name, mask.sum(), "bias", bias, "mae", mae, "p99", np.percentile(abs(diff),99,axis=0),flush=True)
                if abs(bias).max() > .002 or (not furnace and mae.max() > .006):
                    failures.append(name)
    if failures:
        raise SystemExit(f"failed: {failures}")


if __name__ == "__main__":
    main()
