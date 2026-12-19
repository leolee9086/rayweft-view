"""发行程序的 12 块实窗增强验收：复用双实例夹具，要求本机已安装 NR 模型。"""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

import numpy as np
from PIL import Image

from check_mesh_instances import fixture


def check(output: Path):
    with Image.open(output) as image:
        if image.size != (2560, 1697) or image.mode != "RGB":
            raise ValueError(f"成片尺寸或颜色格式不符：{image.size} {image.mode}")
        rgb = np.asarray(image)
    # 只取确定无表面的区域。单看切线可能把宽色带误当成已解决。
    seams = [(rgb, x, 96, 480) for x in (768, 1536, 2304)]
    seams += [(rgb.swapaxes(0, 1), 768, 256, 640),
              (rgb.swapaxes(0, 1), 1536, 1512, 1896)]
    for pixels, x, begin, end in seams:
        strip = pixels[begin:end:4, x - 32:x + 96].astype(float)
        cut = np.abs(strip[:, 32] - strip[:, 31]).mean()
        wide = strip[:, -16:].mean((0, 1)) - strip[:, :16].mean((0, 1))
        print("xy"[int(pixels is not rgb)], x, "cut", round(cut, 4), "wide", wide.round(3))
        if cut > 0.5 or np.max(np.abs(wide)) > 0.5:
            raise ValueError("平坦背景仍有分块色差，请检查包内的合成着色器和覆盖标记")
    # 不能以空帧、全黑背景或缺少一个实例来通过接缝检查。
    bg = rgb[192:224, 256:288].mean((0, 1))
    red = rgb[760:780, 790:810].mean((0, 1))
    green = rgb[810:830, 1840:1860].mean((0, 1))
    if not (20 < bg[0] < bg[2] < 128 and red[0] > red[1] + 40 and green[1] > green[0] + 20):
        raise ValueError(f"内容不符：背景 {bg}，面板 {red}、{green}")
    print("enhanced_photo_ok", "background", bg.round(2), "panels", red.round(2), green.round(2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True, help="已完整解压的发行程序")
    parser.add_argument("--output", type=Path, required=True, help="新 PNG 路径")
    parser.add_argument("--model-dir", type=Path, help="已安装的 NR 模型目录")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    output = args.output.absolute()
    if output.exists() or output.suffix.lower() != ".png":
        parser.error("请提供不存在的 PNG 文件名")
    model = args.model_dir or Path(os.environ["LOCALAPPDATA"]) / "Rayweft/Models/NR-310.8.0"
    if not (model / "manifest.json").is_file():
        parser.error("没有可用的本机模型；请用 --model-dir 指定已安装模型")
    # 必须加载待测包自己的桥和着色器，不借用开发机上的其他运行库。
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("RAYWEFT_TEST_", "RAYWEFT_NR_"))}
    env.update(RAYWEFT_OPEN_NR="1", RAYWEFT_NR_MODEL=str(model.resolve()),
               RAYWEFT_TEST_SIZE="2560x1697", RAYWEFT_TEST_ENHANCED="1",
               RAYWEFT_TEST_FRAMES="4", RAYWEFT_TEST_PHOTO=str(output))
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        run = subprocess.run([exe, "--smoke-rt", fixture(Path(work))], env=env,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
        log = run.stdout.decode("utf-8", errors="replace")
        print(log, flush=True)
        run.check_returncode()
        if "film_window_starts=12" not in log or "nr_targets=[960, 960] inference=true" not in log:
            raise RuntimeError("未完成 12 个真实增强窗口")
    check(output)


if __name__ == "__main__":
    main()
