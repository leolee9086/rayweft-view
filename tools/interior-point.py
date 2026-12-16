"""低散射、等折射率黑盒内的点光连接。参考只积分一次散射，不把多次散射算成数值真值。"""
import json
import runpy
import subprocess
import sys
from pathlib import Path

import numpy as np
import OpenEXR


def single_scatter(light_x):
    # 64² 个子视线，沿 z 用 256 点中点积分，m 将 dz 换为米制路径长度。
    y, x = np.mgrid[:64, :64].reshape(2, -1)
    x, y = [(v + 0.5 - 32) / 32 * np.tan(np.deg2rad(2.5)) for v in (x, y)]
    m = np.sqrt(1 + x*x + y*y)
    value = np.zeros(3)
    g = 0.4
    for z in 1 - (np.arange(256) + 0.5) / 128:
        dx, dy = light_x - (4-z)*x, -(4-z)*y
        r = np.sqrt(dx*dx + dy*dy + z*z)
        cosine = (dx*x + dy*y + z) / (m*r)
        phase = (1-g*g) / (4*np.pi*(1+g*g-2*g*cosine)**1.5)
        # 盒外灯的几何扩散使用完整距离，消光仅发生在 x <= 1 的段内。
        inside = r * (1 - max(0., light_x-1.) / dx)
        tr = np.exp(-((1-z)*m + inside)[:, None] * [0.204, 0.504, 1.004])
        value += np.mean((100*0.004*m*phase/r**2)[:, None] * tr, axis=0) / 128
    return value


def main(root, light_x):
    root.mkdir(parents=True, exist_ok=False)
    slab = runpy.run_path(str(Path(__file__).with_name("interior-slab.py")))["slab"]
    scene = slab(root, 2)
    scene["nodes"] = [dict(mesh=0)]
    ext = scene["materials"][0]["extensions"]
    ext["KHR_materials_ior"]["ior"] = 1.0
    ext["RAYWEFT_interior"].update(absorption=[0.2, 0.5, 1.0], scattering=[0.004]*3, g=0.4)
    model, lamps = root / "box.gltf", root / "lamp.json"
    model.write_text(json.dumps(scene))
    lamp = dict(type="PointLight", translation=[light_x, 0, 0], intensity=100, radius=0)
    lamps.write_text(json.dumps(dict(graph=[lamp])))
    cmd = ["target/release/rayweft-view.exe", "--light-rig", lamps, root, "--render", model, root, "cone"]
    cmd += "--eye 0 0 4 --target 0 0 0 --vertical-fov 5 --width 128 --height 128 --tile 128".split()
    cmd += "--frames 512 --sample-interfaces --no-fast-bounce --bounce-cap 8 --transmission-budget 16".split()
    subprocess.run(cmd, check=True)
    with OpenEXR.File(str(root / "cone/linear.exr")) as image:
        actual = image.channels()["RGB"].pixels.mean((0, 1), dtype=np.float64)
    ref = single_scatter(light_x)
    print("RGB", actual, "single", ref, "relative", actual/ref - 1)
    # 容纳少量高阶散射和点光源近场的长尾。仅作接线回归。
    assert np.max(np.abs(actual/ref - 1)) < 0.05


if __name__ == "__main__":
    root = Path(sys.argv[1])
    main(root, 0.65)
    main(root / "outside", 1.5)
