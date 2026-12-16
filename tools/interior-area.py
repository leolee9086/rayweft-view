"""同介质发光几何回归：黑环境、低散射立方体和独立方形面光源。"""
import json
import runpy
import subprocess
import sys
from pathlib import Path

import numpy as np
import OpenEXR


def single_scatter():
    # 视锥、深度、发光面分别做 Gauss-Legendre 求积，不调用渲染器的采样或概率函数。
    a, w = np.polynomial.legendre.leggauss(8)
    z, wz = np.polynomial.legendre.leggauss(48)
    x, y, z = np.meshgrid(a * np.tan(np.deg2rad(2.5)), a * np.tan(np.deg2rad(2.5)), z, indexing="ij")
    weights = np.einsum("i,j,k->ijk", w, w, wz) / 4
    m = np.sqrt(1 + x*x + y*y)
    dx = .65 - (4-z)*x
    total = np.zeros(3)
    for u, wu in zip(a, w):
        for v, wv in zip(a, w):
            dy, dz = .3*u - (4-z)*y, .3*v - z
            r = np.sqrt(dx*dx + dy*dy + dz*dz)
            cosine = (dx*x + dy*y - dz) / (m*r)
            phase = (1-.4**2) / (4*np.pi*(1+.4**2-.8*cosine)**1.5)
            tr = np.exp(-((1-z)*m+r)[..., None] * [.204, .504, 1.004])
            value = weights * .004 * m * phase * dx / r**3
            total += .09 * wu * wv * (value[..., None]*tr).sum((0,1,2))
    return total


def add_card(s, p):
    pos = np.array([[.65,-.3,-.3],[.65,-.3,.3],[.65,.3,.3],[.65,.3,-.3]], dtype="<f4")
    normal = np.tile(np.array([-1,0,0], dtype="<f4"), (4,1))
    idx = np.array([0,1,2,0,2,3], dtype="<u4")
    data = bytearray()
    for arr in (pos, normal, idx):
        s["bufferViews"].append(dict(buffer=1, byteOffset=len(data), byteLength=arr.nbytes))
        s["accessors"].append(dict(bufferView=len(s["bufferViews"])-1, count=len(arr),
                                   type="SCALAR" if arr is idx else "VEC3", componentType=5125 if arr is idx else 5126))
        data.extend(arr.tobytes())
    s["accessors"][3].update(min=pos.min(0).tolist(), max=pos.max(0).tolist())
    (p/"card.bin").write_bytes(data)
    s["buffers"].append(dict(uri="card.bin", byteLength=len(data)))
    s["materials"].append(dict(doubleSided=True, emissiveFactor=[1,1,1],
                               pbrMetallicRoughness=dict(baseColorFactor=[0,0,0,1], metallicFactor=1, roughnessFactor=0)))
    s["meshes"].append(dict(primitives=[dict(attributes=dict(POSITION=3,NORMAL=4),indices=5,material=1)]))
    s["nodes"].append(dict(mesh=1))
    s["scenes"][0]["nodes"].append(1)


def main(root):
    root.mkdir(parents=True, exist_ok=False)
    slab = runpy.run_path(str(Path(__file__).with_name("interior-slab.py")))["slab"]
    scene = slab(root, 2)
    scene["nodes"] = [dict(mesh=0)]
    ext = scene["materials"][0]["extensions"]
    ext["KHR_materials_ior"]["ior"] = 1.0
    ext["RAYWEFT_interior"].update(absorption=[0.2, 0.5, 1.0], scattering=[0.004]*3, g=0.4)
    add_card(scene, root)
    model = root / "box.gltf"
    model.write_text(json.dumps(scene))
    cmd = ["target/release/rayweft-view.exe", "--render", model, root, "cone", "--uniform-sky", "0"]
    cmd += "--eye 0 0 4 --target 0 0 0 --vertical-fov 5 --width 128 --height 128 --tile 128".split()
    cmd += "--frames 512 --sample-interfaces --no-fast-bounce --bounce-cap 8 --transmission-budget 16".split()
    subprocess.run(cmd, check=True)
    with OpenEXR.File(str(root / "cone/linear.exr")) as image:
        actual = image.channels()["RGB"].pixels.mean((0, 1), dtype=np.float64)
    ref = single_scatter()
    print("RGB", actual, "single", ref, "relative", actual/ref - 1)
    # 容纳少量高阶散射和蒙特卡洛误差。仅作接线回归。
    assert np.max(np.abs(actual/ref - 1)) < 0.05


if __name__ == "__main__":
    main(Path(sys.argv[1]))
