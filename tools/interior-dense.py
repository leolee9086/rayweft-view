"""用法：python tools/interior-dense.py 新目录 Alpha51程序 Alpha52程序。依赖同 interior-area。"""
import json
from pathlib import Path
import runpy
import subprocess
import sys

import numpy as np
import OpenEXR


def measure(root, exe, label, frames):
    name = f"{label}_{frames}"
    args = [exe, "--render", root / "box.gltf", root, name]
    args += "--eye 0 0 4 --target 0 0 0 --vertical-fov 5 --width 128 --height 128 --tile 128".split()
    args += "--sample-interfaces --no-fast-bounce --bounce-cap 8 --transmission-budget 16 --uniform-sky 0".split()
    result = subprocess.run(args + ["--frames", str(frames)], check=True, stdout=subprocess.PIPE)
    meta = json.loads(result.stdout.splitlines()[-1])
    with OpenEXR.File(str(root / name / "linear.exr")) as image:
        rgb = image.channels()["RGB"].pixels.reshape(-1, 3).astype(float)
    # 仅限无几何轮廓的平滑小视场。残差不是对独立参考的像素误差，不修改原始输出。
    y, x = np.mgrid[-1:1:128j, -1:1:128j]
    basis = np.stack([(x**i*y**j).ravel() for i in range(5) for j in range(5-i)], axis=1)
    trend = basis @ np.linalg.lstsq(basis, rgb, rcond=None)[0]
    rms = np.sqrt(np.mean((trend-rgb)**2))
    print(name, "ms", meta["render_wait_ms"], "RGB", rgb.mean(0), "residual", rms)


def main(root, old, new):
    root.mkdir(parents=True, exist_ok=False)
    tools = Path(__file__).parent
    scene = runpy.run_path(str(tools / "interior-slab.py"))["slab"](root, 2)
    scene["nodes"] = [dict(mesh=0)]
    ext = scene["materials"][0]["extensions"]
    ext["KHR_materials_ior"]["ior"] = 1.0
    ext["RAYWEFT_interior"].update(absorption=[.2, .5, 1.], scattering=[5.]*3, g=.4)
    runpy.run_path(str(tools / "interior-area.py"))["add_card"](scene, root)
    (root / "box.gltf").write_text(json.dumps(scene))
    for label, frames in [(51,64), (52,64), (52,256), (51,256), (51,1024), (52,1024), (52,592)]:
        measure(root, old if label == 51 else new, label, frames)


if __name__ == "__main__":
    main(Path(sys.argv[1]), *sys.argv[2:])
