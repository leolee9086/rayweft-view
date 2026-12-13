"""独立检查无压缩 RGB32F 单层 tiled EXR 的所有块，内存只需一块和缩略图。"""

import argparse
import struct
from pathlib import Path

import numpy as np
from PIL import Image


def check(path, scale):
    with path.open("rb") as f:

        def take(fmt):
            return struct.unpack("<" + fmt, f.read(struct.calcsize("<" + fmt)))

        def name():
            buf = bytearray()
            for _ in range(256):
                b = f.read(1)
                if b == b"\0":
                    return buf.decode("ascii")
                if not b:
                    break
                buf.extend(b)
            raise ValueError("EXR 属性名损坏")

        if take("II") != (20000630, 0x202):
            raise ValueError("只支持单层瓦片EXR")
        attrs = {}
        while key := name():
            name()
            (n,) = take("I")
            attrs[key] = f.read(n)
        x, y, r, b = struct.unpack("<4i", attrs["dataWindow"])
        w = r + 1
        h = b + 1
        tx, ty, mode = struct.unpack("<IIB", attrs["tiles"])
        if (
            x
            or y
            or mode
            or attrs["compression"] != b"\0"
            or attrs["channels"]
            != b"".join(bytes([c, 0]) + struct.pack("<4I", 2, 0, 1, 1) for c in b"BGR")
            + b"\0"
        ):
            raise ValueError("布局错误")
        nx = (w + tx - 1) // tx
        ny = (h + ty - 1) // ty
        offsets = take(f"{nx * ny}Q")
        expected = f.tell()
        total = 0.0
        peak = 0.0
        if any(v % scale for v in (w, h, tx, ty)):
            raise ValueError("缩放倍率需整除画幅与块尺寸")
        preview = np.empty((h // scale, w // scale, 3), dtype=np.float32)
        for i in sorted(range(len(offsets)), key=offsets.__getitem__):
            if offsets[i] != expected:
                raise ValueError("块重叠或缺失")
            x = i % nx
            y = i // nx
            left = x * tx
            top = y * ty
            tw = min(tx, w - left)
            th = min(ty, h - top)
            if take("5I") != (x, y, 0, 0, tw * th * 12):
                raise ValueError("块坐标或字节数错误")
            a = (
                np.frombuffer(f.read(tw * th * 12), dtype="<f4")
                .reshape(th, 3, tw)[:, ::-1, :]
                .transpose(0, 2, 1)
            )
            if not np.isfinite(a).all():
                raise ValueError("非有限样本")
            peak = max(peak, float(a.max()))
            total += a.sum(dtype=np.float64)
            expected = f.tell()
            preview[
                top // scale : (top + th) // scale, left // scale : (left + tw) // scale
            ] = a.reshape(th // scale, scale, tw // scale, scale, 3).mean((1, 3))
        if f.read(1):
            raise ValueError("多余数据")
        print(
            w,
            h,
            "tiles",
            len(offsets),
            "bytes",
            expected,
            "mean",
            total / (w * h * 3),
            "max",
            peak,
        )
        return preview


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("image", type=Path)
    p.add_argument("preview", type=Path)
    p.add_argument("--scale", type=int, required=True)
    args = p.parse_args()
    x = np.clip(check(args.image, args.scale), 0, 1)
    with args.preview.open("xb") as dest:
        Image.fromarray(
            np.rint(
                np.where(x <= 0.0031308, x * 12.92, 1.055 * x ** (1 / 2.4) - 0.055)
                * 255
            ).astype("uint8")
        ).save(dest, format="PNG")
