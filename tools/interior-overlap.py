"""合批介质的线性 RGB 验收：匹配折射率，隔离优先级和边界身份。"""
import argparse
import copy
import json
import runpy
import subprocess
from pathlib import Path

import numpy as np
import OpenEXR


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--contacts", action="store_true", help="改测接触面及其两侧可精确表示的微小间距")
    args = parser.parse_args()
    root = args.out
    root.mkdir(parents=True, exist_ok=False)
    plate = runpy.run_path(str(Path(__file__).with_name("interior-slab.py")))["slab"]
    scene = plate(root, 1.0)
    scene["meshes"].append(copy.deepcopy(scene["meshes"][0]))
    scene["meshes"][1]["primitives"][0]["material"] = 1
    scene["materials"].append(copy.deepcopy(scene["materials"][0]))
    scene["scenes"][0]["nodes"] = [0, 1]
    rates = np.array([[0., 1., 3.], [2., 0., 1.]])
    xy = ((np.arange(256)+0.5)/128-1)*np.tan(np.deg2rad(2.5))
    secant = np.sqrt(1+xy[:, None]**2+xy[None, :]**2)
    errors = []
    # A 占 [-0.5,0.5]；从 +Z 看，交叠时依次为入 A、入 B、出 A、出 B。
    # 独立给出各介质实际占用的轴向长度，不用渲染器的状态机求参考。
    cases = [
        ("nested", 0., 0.5, [2, 1], [0.5, 0.5]),
        ("outer", 0., 0.5, [1, 2], [1., 0.]),
        ("overlap", -0.5, 1., [1, 2], [1., 0.5]),
        ("reverse", -0.5, 1., [2, 1], [0.5, 1.]),
        ("tie", -0.5, 1., [1, 1], [0.5, 1.]),
    ]
    if args.contacts:
        # B 的前表面在 -0.5 + delta。用 2 的幂让节点平移在 float32 中仍精确，
        # 排除导出时几何已经被舍入到同一位置。交叠时 A 优先，只扣除 B 被覆盖的部分。
        cases = []
        for step in (-32, -1, 0, 1, 32):
            delta = step * 2.0**-23
            name = f"gap-{abs(step)}" if step < 0 else (f"overlap-{step}" if step else "touch")
            cases.append((name, -1. + delta, 1., [1, 2], [1., 1.-max(delta, 0.)]))
    for name, z, depth, priorities, lengths in cases:
        scene["nodes"] = [dict(mesh=0), dict(mesh=1, scale=[0.7, 0.7, depth], translation=[0, 0, z])]
        for i, mat in enumerate(scene["materials"]):
            ext = mat["extensions"]
            ext["KHR_materials_ior"]["ior"] = 1.0
            ext["RAYWEFT_interior"].update(absorption=rates[i].tolist(), priority=priorities[i])
        path = root / (name+".gltf")
        path.write_text(json.dumps(scene), encoding="utf-8")
        cmd = [str(args.exe), "--render", str(path), str(root), name]
        cmd += "--eye 0 0 2 --target 0 0 0 --vertical-fov 5 --width 256 --height 256 --frames 8".split()
        cmd += " --uniform-sky 1 --sample-stats --sample-interfaces --no-fast-bounce --transmission-budget 16".split()
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
        expected = np.exp(-secant[..., None]*(np.array(lengths) @ rates))
        with OpenEXR.File(str(root/name/"sample-mean.exr")) as image:
            rgb = image.channels()["RGB"].pixels
            assert rgb.shape == expected.shape and np.isfinite(rgb).all()
            error = np.abs(rgb-expected).max()
            errors.append(error)
            bad = np.any(np.abs(rgb-expected) > 0.0001, axis=2).sum()
            print(name, rgb.mean((0, 1), dtype=float), expected.mean((0, 1)),
                  "max", error, "failed pixels", bad, flush=True)
    if max(errors) > 0.0001:
        raise SystemExit("合批介质逐像素误差超限")


if __name__ == "__main__":
    main()
