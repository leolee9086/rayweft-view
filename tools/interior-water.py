"""平行杯壁截面：用非相干多程递推验证空气/玻璃/水/玻璃/空气。"""
import argparse
import copy
import json
import runpy
import subprocess
from pathlib import Path

import numpy as np
import OpenEXR


def reference(angle, layers):
    # 每个像素守恒 n sin(theta)。层按相机到背景顺序；两侧空气等亮，
    # 两端折射率相同，传输路径的辐亮度 n² 比值相消。
    xy = ((np.arange(256)+0.5)/128-1)*np.tan(np.deg2rad(2.5))
    ci = (np.cos(angle)+xy[None, :]*np.sin(angle))/np.sqrt(1+xy[:, None]**2+xy[None, :]**2)
    sin2 = 1-ci**2
    indices = [1.] + [layer[0] for layer in layers] + [1.]
    cosines = [np.sqrt(1-sin2/n**2)[..., None] for n in indices]
    reflection, transmission = 0., 1.
    for j in reversed(range(len(indices)-1)):
        a, b = indices[j:j+2]
        u, v = cosines[j:j+2]
        r = 0.5*(((a*u-b*v)/(a*u+b*v))**2 + ((b*u-a*v)/(b*u+a*v))**2)
        if j < len(layers):
            _, width, absorption = layers[j]
            t = np.exp(-width*absorption/v)
            reflection = reflection*t*t
            transmission = transmission*t
        # 已合成的后缀与当前界面之间，每多一次往返就乘 r*reflection。
        gain = (1-r)/(1-r*reflection)
        transmission = gain*transmission
        reflection = r + (1-r)*gain*reflection
    return reflection+transmission


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--contact", choices=["exact", "metric"],
                        help="直接接触：二进制精确尺寸，或常用 4/80 mm 尺寸")
    args = parser.parse_args()
    root = args.out
    root.mkdir(parents=True, exist_ok=False)
    slab = runpy.run_path(str(Path(__file__).with_name("interior-slab.py")))["slab"]
    model = slab(root, 1.)
    model["meshes"].append(copy.deepcopy(model["meshes"][0]))
    model["meshes"][1]["primitives"][0]["material"] = 1
    model["materials"].append(copy.deepcopy(model["materials"][0]))
    model["scenes"][0]["nodes"] = [0, 1, 2]
    # R 无吸收，G 只在玻璃吸收，B 只在水中吸收，便于分开归因。
    # 接触夹具用二进制可精确表示的尺寸，避免节点变换本身生成微小空气层。
    wall = 1/256 if args.contact == "exact" else .004
    depth = 20/256 if args.contact == "exact" else .08
    glass = (1.52, wall, np.array([0., 80., 0.]))
    water = (1.333, depth, np.array([0., 0., 12.]))
    for i, (ior, width, rates) in enumerate([glass, water]):
        ext = model["materials"][i]["extensions"]
        ext["KHR_materials_ior"]["ior"] = ior
        ext["KHR_materials_volume"]["thicknessFactor"] = width
        ext["RAYWEFT_interior"].update(absorption=rates.tolist(), priority=i+1)
    failures = []
    for deg in [0, 60]:
        angle = np.deg2rad(deg)
        expected = reference(angle, [glass, water, glass])
        np.testing.assert_allclose(expected[..., 0], 1., atol=1e-12, rtol=0)
        means = []
        first = None
        for mm in ([0.] if args.contact else [0.25, 3.0]):
            # 玻璃优先。移动藏在两侧玻璃内部的水面，不得改变 80 mm 有效水程。
            name = f"a{deg}-overlap{round(mm*1000)}um"
            center = (depth+wall)/2
            model["nodes"] = [dict(mesh=0, scale=[1,1,wall], translation=[0,0,z])
                              for z in [center,-center]]
            model["nodes"].append(dict(mesh=1, scale=[.9,.9,depth+.002*mm]))
            path = root / (name+".gltf")
            path.write_text(json.dumps(model), encoding="utf-8")
            cmd = [str(args.exe), "--render", str(path), str(root), name,
                   "--eye", str(2*np.sin(angle)), "0", str(2*np.cos(angle)), "--target", "0", "0", "0"]
            cmd += "--vertical-fov 5 --width 256 --height 256 --frames 256 --uniform-sky 1".split()
            cmd += " --bounce-cap 8 --transmission-budget 16 --sample-interfaces --sample-stats --no-fast-bounce".split()
            subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
            with OpenEXR.File(str(root/name/"sample-mean.exr")) as image:
                rgb = image.channels()["RGB"].pixels
                assert rgb.shape == expected.shape and np.isfinite(rgb).all()
                means.append(rgb.mean((0,1), dtype=float))
                error = means[-1]-expected.mean((0,1))
                rmse = np.sqrt(np.mean((rgb-expected)**2, axis=(0,1)))
                if first is None:
                    first = rgb.copy()
                else:
                    # 同种子和光学界面，移动被遮蔽的几何面不应引入局部黑斑。
                    delta = np.abs(first-rgb)
                    print("pixel drift", deg, delta.max(), np.sqrt(np.mean(delta**2)), flush=True)
                    if delta.max() > .001:
                        failures.append(f"pixel-drift-{deg}")
            print(name, "mean", means[-1], "bias", error, "rmse", rmse, flush=True)
            if np.max(np.abs(error)) > .002 or rmse.max() > .025:
                failures.append(name)
        if args.contact:
            continue
        drift = np.abs(means[0]-means[1]).max()
        print("drift", deg, drift, flush=True)
        if drift > .001:
            failures.append(f"drift-{deg}")
    if failures:
        raise SystemExit(f"failed: {failures}")


if __name__ == "__main__":
    main()
