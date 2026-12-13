"""与 window-reference 的两套独立积分网格比较。只衡量 20×20 区域均值，不代表逐像素误差。"""

import argparse
import json
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def evaluate(root, room, grid, abba):
    reference = []
    for line in grid.read_text(encoding="utf-8-sig").splitlines():
        label, _, data = line.split(" ", 2)
        if label.lower() == room:
            reference.append(np.array(json.loads(data)).reshape(9, 16))
    a, b = reference
    ref = (a + b) / 2
    scale = ref.mean()
    floor = np.sqrt(np.mean((a - b) ** 2)) / 2
    print(room, "reference mean", scale, "reference floor %", 100 * floor / scale)
    cols = []
    for variant in ["0", "0.8"]:
        path = root / f"{room}-{variant}"
        images = []
        case = "A" if variant == "0" else "B"
        files = (
            root.glob(f"{room}-*-?{case}/sample-mean.exr")
            if abba
            else path.glob("*/sample-mean.exr")
        )
        for f in sorted(files):
            images.append(
                OpenEXR.File(str(f)).channels()["RGB"].pixels.mean(2, dtype=np.float64)
            )
        rgb = np.stack(images)
        block = rgb.reshape(len(rgb), 9, 20, 16, 20).mean(axis=(2, 4))
        diff = block - ref
        # 两副本交叉乘积在独立假设下去掉参考噪声；不剪掉负的局部贡献。
        mse = np.mean((block - a) * (block - b))
        print(
            variant,
            "RMSE %",
            100 * np.sqrt(np.mean(diff**2)) / scale,
            "corrected MSE",
            mse,
            "bias %",
            100 * diff.mean() / scale,
        )
        # 白色=参考均值的 2.5 倍；误差以参考均值的 ±20% 为满量程，红过亮蓝过暗。
        show = rgb[0] / (2.5 * scale)
        signed = diff.mean(0).repeat(20, 0).repeat(20, 1) / (0.2 * scale)
        cols.append(
            np.vstack(
                [
                    np.repeat(show[:, :, None], 3, 2),
                    np.zeros((5, 320, 3)),
                    np.stack([signed, np.zeros_like(signed), -signed], axis=2),
                ]
            )
        )
    combined = np.hstack([cols[0], np.zeros((365, 6, 3)), cols[1]])
    Image.fromarray(np.rint(255 * np.clip(combined, 0, 1)).astype("uint8")).save(
        root / (room + "-error.png")
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--grid", type=Path)
    parser.add_argument("--abba", action="store_true")
    args = parser.parse_args()
    for name in ("window", "double"):
        evaluate(args.root, name, args.grid or args.root / "grid.txt", args.abba)
