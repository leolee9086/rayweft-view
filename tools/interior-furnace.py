"""真实主路径无吸收白炉：常量环境中无损球体不应变暗。"""
import argparse
import json
import runpy
import subprocess
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--frames", type=int, default=128)
    args = parser.parse_args()
    root = args.out
    root.mkdir(parents=True, exist_ok=False)
    lens = runpy.run_path(str(Path(__file__).with_name("sphere-refraction.py")))
    path = lens["fixture"](root, True)
    scene = json.loads(path.read_text())
    # 此独立白炉只含单位球；无外部光条、无遮挡，表面及内部不吸收。
    scene["scenes"][0]["nodes"] = [0]
    scene["extensionsUsed"].append("RAYWEFT_interior")
    errors = []
    for sigma in [0, 1, 3]:
        name = f"s{sigma}"
        material = scene["materials"][0]["extensions"]
        material["RAYWEFT_interior"] = dict(absorption=[0]*3, scattering=[sigma]*3, g=0.4, priority=1)
        model = root / (name+".gltf")
        model.write_text(json.dumps(scene))
        cmd = ["target/release/rayweft-view.exe", "--render", str(model), str(root), name]
        cmd += "--eye 0 0 4 --target 0 0 0 --vertical-fov 34 --width 256 --height 256".split()
        cmd += "--uniform-sky 1 --bounce-cap 8 --transmission-budget 16 --sample-interfaces --sample-stats --no-fast-bounce".split()
        subprocess.run(cmd+["--frames",str(args.frames)],check=True,stdout=subprocess.DEVNULL)
        rgb = OpenEXR.File(str(root/name/"sample-mean.exr")).channels()["RGB"].pixels
        assert np.isfinite(rgb).all()
        yy,xx = np.mgrid[:256,:256]+0.5
        r = np.hypot(xx-128,yy-128)
        assert abs(rgb[r>120].mean()-1)<0.002
        regions = [rgb[r<50].mean(),rgb[(r>=50)&(r<98)].mean()]
        errors.extend(abs(float(v)-1) for v in regions)
        print(name,"center,ring",regions,"ms",json.loads((root/name/"result.json").read_text())["render_wait_ms"],flush=True)
        Image.fromarray(np.rint(np.clip(rgb*0.75,0,1)*255).astype(np.uint8)).save(root/(name+".png"))
    if max(errors)>0.02:
        raise ValueError(f"white furnace error: {max(errors):.6f}")


if __name__ == "__main__":
    main()
