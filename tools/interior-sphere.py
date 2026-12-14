"""全高清封闭网格介质验证。使用独立生成的标定几何，不修改外部测试场景。"""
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
    parser.add_argument("--frames", type=int, default=96)
    parser.add_argument("--measure-only", action="store_true")
    args = parser.parse_args()
    root = args.out
    lens = runpy.run_path(str(Path(__file__).with_name("sphere-refraction.py")))
    if not args.measure_only:
        root.mkdir(parents=True, exist_ok=False)
        model = lens["fixture"](root, True)
        scene = json.loads(model.read_text())
        scene["extensionsUsed"].append("RAYWEFT_interior")
    image = Image.new("RGB", (1920, 720))
    results = []
    absorption = [0.08, 0.45, 1.1]
    for i, (name, a, s) in enumerate([("clear", [0]*3, 0), ("tint", absorption, 0), ("scatter", absorption, 1.2)]):
        if not args.measure_only:
            scene["materials"][0]["extensions"]["RAYWEFT_interior"] = dict(
                absorption=a, scattering=[s]*3, g=0.4, priority=1)
            model = root / (name+".gltf")
            model.write_text(json.dumps(scene))
            cmd = ["target/release/rayweft-view.exe", "--render", str(model), str(root), name]
            cmd += "--eye 0 0 4 --target 0 0 0 --vertical-fov 34 --width 1920 --height 1080".split()
            cmd += "--uniform-sky 0 --bounce-cap 8 --transmission-budget 16 --sample-interfaces --sample-stats --no-fast-bounce".split()
            subprocess.run(cmd+["--frames", str(args.frames)], check=True)
        rgb = OpenEXR.File(str(root/name/"sample-mean.exr")).channels()["RGB"].pixels
        assert np.isfinite(rgb).all() and rgb.shape == (1080,1920,3)
        im = Image.fromarray(np.rint(np.clip(rgb,0,1)**(1/2.2)*255).astype(np.uint8))
        im.save(root/(name+".png"))
        image.paste(im.crop((480,0,1440,1080)).resize((640,720),Image.Resampling.LANCZOS),(640*i,0))
        bright = rgb[530:550,780:820].mean(axis=(0,1),dtype=float)
        dark = rgb[500:580,930:990].mean(axis=(0,1),dtype=float)
        print(name,bright,dark,flush=True)
        results.append((bright,dark))
    image.save(root/"compare.png")
    image.save(root/"compare.jpg",quality=91)
    # 取远离光条边缘的近轴区域；忽略高阶内反射，仅用首程弦长近似检查吸收量级。
    x = np.arange(780,820)+0.5-960
    slope = x*np.tan(np.deg2rad(17))/540
    impact = 4*slope/np.sqrt(1+slope**2)
    chord = 2*np.sqrt(1-(impact/1.5)**2)
    expected = np.exp(-chord[:,None]*absorption).mean(0)
    assert results[0][0].min()>0.8
    measured = results[1][0]/results[0][0]
    print("attenuation", measured, "first pass",expected)
    assert max(abs(measured-expected))<0.025
    assert results[2][1][0]>results[1][1][0]+0.002
    assert results[2][0][0]<results[1][0][0]*0.7


if __name__=="__main__":
    main()
