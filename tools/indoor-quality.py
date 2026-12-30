"""Bistro44 固定机位：比较两个 --render 目录的同曝光图、局部明暗尾差和帧时。

uv run --no-project --with numpy --with openexr --with pillow --with scipy python tools/indoor-quality.py BEFORE AFTER OUT [--reference REF_A REF_B]
机位：--eye -12.44308 2.45917 11.47251 --target -11.48802 2.38949 11.18442 --vertical-fov 45
参考为同机位同天空的两组 --sample-stats，先在线性域平均。阈值计数含真实纹理，
只用于同区对照；帧时取渲染段，未计入窗口合成。输出图片均为左旧右新。
"""
import argparse
import json
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image
from scipy.ndimage import median_filter


REGIONS = {"ceiling": (365, 9, 120, 22), "floor": (106, 377, 95, 71),
           "wall": (27, 152, 43, 107), "wood": (430, 115, 125, 23)}
CROPS = {"ceiling": (596, 112, 498, 165), "floor": (166, 726, 453, 241),
         "wall": (39, 208, 157, 341), "wood": (670, 120, 718, 280)}


def crop(image, rect, width):
    scale = image.shape[1] / width
    x, y, w, h = (int(a * scale) for a in rect)
    return image[y:y+h, x:x+w]


def linear(folder, stem):
    pixels = OpenEXR.File(str(folder / (stem + ".exr"))).channels()["RGB"].pixels
    if not np.isfinite(pixels).all():
        raise ValueError(f"{folder}: 非有限像素")
    return pixels.astype(np.float32)


def display(rgb):
    u = np.maximum(rgb * 256, 0)
    return np.uint8(255 * (u / (1 + u)) ** (1 / 2.2))


def luma(rgb):
    return rgb @ np.array([0.2126, 0.7152, 0.0722])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        p.add_argument(name, type=Path)
    p.add_argument("--reference", nargs=2, type=Path, default=[])
    args = p.parse_args()
    runs = [args.before, args.after]
    meta = [json.loads((d / "result.json").read_bytes()) for d in runs + args.reference]
    for i, m in enumerate(meta[1:], 1):
        keys = ["eye", "target", "vertical_fov", "size", "uniform_sky", "exposure"]
        if i == 1:
            keys += ["seed", "frames", "product"]
        for key in keys:
            if m[key] != meta[0][key]:
                raise ValueError(f"拍摄条件不同：{key}")
    ref = None
    if args.reference:
        ref = luma(display(sum(linear(d, "sample-mean") for d in args.reference) / 2))
    args.out.mkdir(parents=True, exist_ok=False)
    images = []
    for name, path, m in zip(("before", "after"), runs, meta):
        image = display(linear(path, "linear"))
        images.append(image)
        Image.fromarray(image).save(args.out / f"{name}.png")
        y = luma(image)
        residual = y - median_filter(y, size=3)
        print(name, m["size"], m["frames"], "frames, ms/frame", round(m["stage_ms"]["render"] / m["frames"], 2))
        for key, box in REGIONS.items():
            d = crop(residual, box, 960)
            mae = "" if ref is None else f" MAE={crop(abs(y - ref), box, 960).mean():.2f}"
            print(f"  {key}: bright={np.sum(d > 10)} dark={np.sum(d < -10)}{mae}")
    for key, box in CROPS.items():
        pair = np.hstack([crop(im, box, 1920) for im in images])
        Image.fromarray(pair).save(args.out / f"{key}.png")


if __name__ == "__main__":
    main()
