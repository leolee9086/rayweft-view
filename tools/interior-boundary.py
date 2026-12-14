"""用真实 CLI 验收显式介质导入；只把指定拓扑诊断当作预期拒绝。"""
import argparse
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
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    make = runpy.run_path(str(Path(__file__).with_name("interior-slab.py")))["slab"]
    for name, diagnostic in [("open", "开放边界"), ("flip", "同向重边"),
                             ("inside", "朝内"), ("degenerate", "退化三角形"),
                             ("split", None), ("ordinary", None)]:
        root = args.out / name
        root.mkdir()
        model = make(root, 0.004)
        model["nodes"] = [dict(mesh=0)]
        acc = model["accessors"][2]
        buf = root / "slab.bin"
        data = bytearray(buf.read_bytes())
        faces = np.frombuffer(data, dtype="<u4", offset=model["bufferViews"][2]["byteOffset"]).reshape(-1, 3)
        if name in ("open", "ordinary"):
            acc["count"] -= 3
            if name == "ordinary":
                del model["materials"][0]["extensions"]["RAYWEFT_interior"]
                model["extensionsUsed"].remove("RAYWEFT_interior")
        elif name == "split":
            # 两个单独开放的图元，同属一个闭合材质，不能逐图元误拒。
            acc["count"] //= 2
            model["accessors"].append(dict(acc, byteOffset=acc["count"]*4))
            prims = model["meshes"][0]["primitives"]
            prims.append(dict(prims[0], indices=3))
        elif name == "degenerate":
            faces[0, 1] = faces[0, 0]
        else:
            part = faces if name == "inside" else faces[:1]
            part[:, [0, 1]] = part[:, [1, 0]]
        buf.write_bytes(data)
        path = root / "case.gltf"
        path.write_text(json.dumps(model), encoding="utf-8")
        cmd = [str(args.exe), "--render", str(path), str(root), "image"]
        cmd += "--eye 0 0 2 --target 0 0 0 --vertical-fov 5 --width 256 --height 256 --frames 16".split()
        cmd += " --uniform-sky 1 --sample-stats --sample-interfaces --no-fast-bounce".split()
        run = subprocess.run(cmd, capture_output=True)
        log = (run.stdout+run.stderr).decode("utf-8", errors="replace")
        image = root / "image" / "sample-mean.exr"
        if diagnostic:
            if (run.returncode == 0 or image.exists() or diagnostic not in log
                    or "RAYWEFT_interior" not in log or "材质 0" not in log):
                raise RuntimeError(f"{name}: 未按指定原因拒绝：{log[-800:]}")
        else:
            if run.returncode:
                raise RuntimeError(log[-800:])
            with OpenEXR.File(str(image)) as file:
                rgb = file.channels()["RGB"].pixels
                assert np.isfinite(rgb).all()
                if name == "split":
                    np.testing.assert_allclose(rgb.mean((0, 1), dtype=float), [1, .674714, .320869], atol=.002)
        print(name, diagnostic or "已出图", flush=True)


if __name__ == "__main__":
    main()
