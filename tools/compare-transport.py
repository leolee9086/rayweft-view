"""同尺度比较线性图像。先以像素面积降到参考网格，不做自动配准、自动曝光或滤波补偿。"""

import argparse
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def load(path):
    rgb = OpenEXR.File(str(path)).channels()["RGB"].pixels.astype(np.float64)
    if not np.isfinite(rgb).all():
        raise ValueError(f"非有限值: {path}")
    return rgb


def reduce_to(image, shape):
    h, w, _ = shape
    if image.shape[0] % h or image.shape[1] % w:
        raise ValueError("要求整数倍率")
    a, b = image.shape[0] // h, image.shape[1] // w
    if a != b:
        raise ValueError("宽高比不同")
    return image.reshape(h, a, w, b, 3).mean((1, 3))


def display(x):
    x = np.clip(x, 0, 1)
    return np.rint(
        np.where(x <= 0.0031308, x * 12.92, 1.055 * x ** (1 / 2.4) - 0.055) * 255
    ).astype(np.uint8)


def main(args):
    refs = np.stack([load(p) for p in args.reference])
    ref = refs.mean(0)
    x, y, w, h = args.region
    if min(x, y) < 0 or min(w, h) < 1 or x + w > ref.shape[1] or y + h > ref.shape[0]:
        raise ValueError("测量区域越界")
    roi = np.s_[y : y + h, x : x + w]
    print("reference ROI", refs[:, y : y + h, x : x + w].mean(axis=(1, 2, 3)))
    images = [ref]
    ref_mean = ref[roi].mean()
    if ref_mean <= 0:
        raise ValueError("参考均值非正，不能报告相对误差")
    for path in args.candidate:
        test = reduce_to(load(path), ref.shape)
        images.append(test)
        mean = test[roi].mean()
        print(
            path.parent.name,
            f"mean {mean:.6g} bias {100 * (mean / ref_mean - 1):+.2f}% full_rmse {np.sqrt(np.mean((test - ref) ** 2)):.6g}",
        )
    if len(images) % args.cols:
        raise ValueError("输出布局必须填满整行")
    rows = [
        np.hstack(images[i : i + args.cols]) for i in range(0, len(images), args.cols)
    ]
    with args.output.open("xb") as out:
        Image.fromarray(display(np.vstack(rows) * args.gain)).save(out, format="PNG")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--reference", type=Path, nargs="+", required=True)
    p.add_argument("--candidate", type=Path, nargs="+", required=True)
    p.add_argument(
        "--region", type=int, nargs=4, required=True, metavar=("X", "Y", "W", "H")
    )
    p.add_argument("--cols", type=int, default=2)
    p.add_argument("--gain", type=float, default=1.0)
    main(p.parse_args())
