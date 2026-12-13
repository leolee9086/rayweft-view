"""带缓存的分块回归。参照未切块的相同路径，不把未切块当成物理真值。"""

import argparse
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def load(path):
    x = OpenEXR.File(str(path)).channels()["RGB"].pixels.astype(np.float64)
    if not np.isfinite(x).all():
        raise ValueError("非有限线性RGB")
    return x


def rms(x):
    return np.sqrt(np.mean(x * x))


def metrics(test, ref, tile):
    if test.shape != ref.shape:
        raise ValueError("图像尺寸不同")
    delta = test - ref
    # 比较差值图的一阶差分：扣掉原场景本身的真实边缘，不把竖窗框误作接缝。
    edges = []
    interior = []
    for axis in (0, 1):
        grad = np.diff(np.moveaxis(delta, axis, 0), axis=0)
        at = np.arange(1, len(grad) + 1) % tile == 0
        edges.append(grad[at].ravel())
        interior.append(grad[~at].ravel())
    seam = rms(np.concatenate(edges))
    inside = rms(np.concatenate(interior))
    print(
        "RMSE",
        rms(delta),
        "mean_diff",
        delta.mean(),
        "seam_gradient",
        seam,
        "inside_gradient",
        inside,
    )
    return delta


def run(args):
    ref = load(args.reference)
    fwd = load(args.forward)
    rev = load(args.reverse)
    if not 0 < args.tile < min(ref.shape[:2]):
        raise ValueError("至少需要两行两列")
    print("forward")
    delta = metrics(fwd, ref, args.tile)
    print("reverse")
    metrics(rev, ref, args.tile)
    print("order")
    order = metrics(fwd, rev, args.tile)
    if args.output:
        # 两个差分图都用相同的亮度比例，红正蓝负。
        def error(x):
            v = x.mean(2) * args.gain
            return np.stack((v, np.zeros_like(v), -v), axis=-1)

        def srgb(x):
            return np.where(
                x <= 0.0031308, 12.92 * x, 1.055 * np.maximum(x, 0) ** (1 / 2.4) - 0.055
            )

        image = np.vstack(
            [np.hstack((srgb(ref), srgb(fwd))), np.hstack((error(delta), error(order)))]
        )
        with args.output.open("xb") as out:
            Image.fromarray(np.rint(np.clip(image, 0, 1) * 255).astype("uint8")).save(
                out, format="PNG"
            )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["reference", "forward", "reverse"]:
        p.add_argument(name, type=Path)
    p.add_argument("--tile", type=int, required=True)
    p.add_argument("--output", type=Path)
    p.add_argument("--gain", type=float, default=4.0)
    run(p.parse_args())
