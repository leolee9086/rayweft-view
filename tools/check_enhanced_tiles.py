"""从发行包无窗运行真实增强，检查自动分页、完整显示版和跨窗背景。"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

import numpy as np
from PIL import Image

from check_mesh_instances import fixture


def check(output, log):
    result = json.loads((output / "result.json").read_text(encoding="utf-8"))["result"]
    page = result["paging"]
    post = page["enhancement"]
    w, h = result["plan"]["size"]
    if (w, h) != (2561, 1697) or page["edge"] is not None or min(post["grid"]) < 2:
        raise RuntimeError(f"期待自动分页及双轴过渡，实际 {page}")
    if ("inference=true" not in log or "OpenDLSS-NR" not in result["plan"]["profile"]["display_provider"]
            or not result["stamp"]["complete"] or result["stamp"]["step"] != 4
            or result["linear_hdr"] or (output / "linear.exr").exists()):
        raise RuntimeError("需要完成四帧原生采样并交付真实 NR 显示版")
    with Image.open(output / "display.png") as im:
        if im.size != (w, h):
            raise RuntimeError(f"显示版尺寸错误 {im.size}")
        # 两个自发光实例位于中间，四周无遮挡。横纵边带横跨所有后期窗。
        bands = [np.asarray(im.crop(box).convert("RGB"), dtype=np.int16) for box in (
            (0, 0, w, 16), (0, h - 16, w, h), (0, 0, 16, h), (w - 16, 0, w, h))]
        sky_range = max(int(np.ptp(a, axis=(0, 1)).max()) for a in bands)
        if sky_range > 1:
            raise RuntimeError(f"均匀背景出现跨窗色差 {sky_range}")
        strip = np.asarray(im.crop((0, h // 2 - 4, w, h // 2 + 4)).convert("RGB"), dtype=np.int16)
        for bars in (strip[:, :w//2], strip[:, w//2:]):
            delta = bars[:, :, 0] - bars[:, :, 1]
            if delta.max() < 40 or delta.min() > -40:
                raise RuntimeError("合成前景缺少红绿纹理")
    print("enhanced_tiles", json.dumps({"size": [w, h], "native": page["grid"],
          "post": post, "sky_range": sky_range, "frames": result["stamp"]["step"]}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True, help="已解压的发行程序")
    parser.add_argument("--output", type=Path, required=True, help="新成片目录，末级用英文、数字或连字符")
    parser.add_argument("--model-dir", type=Path, help="已安装的 NR 模型目录")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    output = args.output.absolute()
    if output.exists():
        parser.error("请提供新的成片目录名")
    model = args.model_dir or Path(os.environ["LOCALAPPDATA"]) / "Rayweft/Models/NR-310.8.0"
    if not (model / "manifest.json").is_file():
        parser.error("请用 --model-dir 指定已安装模型")
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("RAYWEFT_TEST_", "RAYWEFT_NR_"))}
    env.update(RAYWEFT_OPEN_NR="1", RAYWEFT_NR_MODEL=str(model.resolve()))
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        args = [exe, "--render", fixture(Path(work)), output.parent, output.name,
                "--width", "2561", "--height", "1697", "--frames", "4", "--display-only",
                "--eye", "0", "0", "3", "--target", "0", "0", "0", "--bounce-cap", "2"]
        run = subprocess.run(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
        log = run.stdout.decode("utf-8", errors="replace")
        if run.returncode:
            raise RuntimeError(log[-2000:])
        check(output, log)


if __name__ == "__main__":
    main()
