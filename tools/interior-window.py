"""斜视 6 mm 实体玻璃，以两个靶距检查主透射光束位移。非真实室内照度测试。"""
import json
import runpy
import subprocess
import sys
from pathlib import Path

import numpy as np
import OpenEXR

slab = runpy.run_path(str(Path(__file__).with_name("interior-slab.py")))["slab"]


def fixture(root):
    import copy
    scene = slab(root, .006)
    scene["materials"].append(dict(doubleSided=True, pbrMetallicRoughness=dict(
        baseColorFactor=[0,0,0,1], metallicFactor=1, roughnessFactor=0)))
    scene["meshes"].append(copy.deepcopy(scene["meshes"][0]))
    scene["meshes"][1]["primitives"][0]["material"] = 1
    # 右半屏黑靶在无玻璃时恰从中央开始，前表面 z=-depth。
    for mm in (100, 450):
        depth = mm / 1000
        scene["nodes"] = [dict(mesh=0), dict(mesh=1, translation=[1-depth,0,-depth-.003])]
        scene["scenes"][0]["nodes"] = [0, 1]
        model = root / f"edge{mm}.gltf"
        model.write_text(json.dumps(scene))
        cmd = ["target/release/rayweft-view.exe", "--render", model, root, f"edge{mm}"]
        cmd += "--eye 1 0 1 --target 0 0 0 --vertical-fov 5 --width 512 --height 128 --tile 512".split()
        cmd += "--frames 128 --uniform-sky 1 --sample-interfaces --no-fast-bounce --bounce-cap 8 --transmission-budget 16".split()
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)


def measure(rgb, depth):
    # 对红通道无吸收。黑靶上的反射底包含前界面及各次内部反射。
    focal = 64 / np.tan(np.deg2rad(2.5))
    columns = np.arange(250, 262) + .5
    u = (columns - 256) / focal
    v = ((np.arange(128)+.5-64) / focal)[:, None]
    ci = (1+u)/np.sqrt(2*(1+u*u+v*v))
    ct = np.sqrt(1-(1-ci*ci)/2.25)
    r = .5*(((ci-1.5*ct)/(ci+1.5*ct))**2+((1.5*ci-ct)/(1.5*ci+ct))**2)
    # 双面直接透射 (1-R)^2，偶数次内反射形成很弱的偏移副像。
    base = 2*r/(1+r)
    measured = ((rgb[:,250:262,0]-base)/(1-base)).sum(axis=1).mean()-6
    lo, hi = -6., 6.
    for _ in range(48):
        mid = (lo+hi)/2
        u = mid/focal
        # 相机位于 (1,0,1)；中心行空气与玻璃的横向斜率。
        slope = (1-u)/(1+u)
        glass = slope/np.sqrt(2.25+1.25*slope*slope)
        if (1+depth)*(1-slope)+.006*(slope-glass) > 0:
            hi = mid
        else:
            lo = mid
    u = measured/focal
    offset_mm = -2000*(1+depth)*u/(1+u)
    print(depth, "observed_px", measured, "Snell_px", mid, "offset_mm", offset_mm)
    assert abs(measured-mid) < .2
    return offset_mm


if __name__ == "__main__":
    root = Path(sys.argv[1])
    root.mkdir(parents=True, exist_ok=False)
    fixture(root)
    for mm in (100, 450):
        with OpenEXR.File(str(root/f"edge{mm}"/"linear.exr")) as image:
            rgb = image.channels()["RGB"].pixels.astype(float)
        measure(rgb, mm/1000)
