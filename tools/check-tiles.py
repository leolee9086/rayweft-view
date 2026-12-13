"""独立检查无压缩 RGB32F 单层 tiled EXR 的所有块，内存只需一块和缩略图。"""

import argparse
import struct
from contextlib import nullcontext
from pathlib import Path

import numpy as np
from PIL import Image


def header(f):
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

    return w, h, tx, ty, nx, offsets


def check(path, scale, opposite=None, alternate=False):
    with (
        path.open("rb") as f,
        opposite.open("rb") if opposite else nullcontext() as other,
    ):
        w, h, tx, ty, nx, offsets = header(f)

        def take(fmt):
            return struct.unpack("<" + fmt, f.read(struct.calcsize("<" + fmt)))

        if other:
            ow, oh, ox, oy, on, alt = header(other)
            if (ow, oh) != (w, h):
                raise ValueError("画幅不匹配")
            if not alternate and (
                (tx, ty) != (ox, oy) or list(alt) != sorted(alt, reverse=True)
            ):
                raise ValueError("并非等尺寸逆序文件")
            # 不同分块的交集逐片复制到当前块内，不分配整幅对照图。
            expected_alt = other.tell()
            for j in sorted(range(len(alt)), key=alt.__getitem__):
                if alt[j] != expected_alt:
                    raise ValueError("对照块重叠或缺失")
                expected_alt += 20 + 12 * min(ox, w - (j % on) * ox) * min(
                    oy, h - (j // on) * oy
                )
            if other.seek(0, 2) != expected_alt:
                raise ValueError("对照文件长度错误")
            square = largest = 0.0
            different = 0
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
            if other:
                pair = np.empty_like(a)
                for row in range(top // oy, (top + th - 1) // oy + 1):
                    for col in range(left // ox, (left + tw - 1) // ox + 1):
                        x0, y0 = col * ox, row * oy
                        pw, ph = min(ox, w - x0), min(oy, h - y0)
                        other.seek(alt[row * on + col])
                        if struct.unpack("<5I", other.read(20)) != (
                            col,
                            row,
                            0,
                            0,
                            pw * ph * 12,
                        ):
                            raise ValueError("对照块寻址错误")
                        data = (
                            np.frombuffer(other.read(pw * ph * 12), dtype="<f4")
                            .reshape(ph, 3, pw)[:, ::-1, :]
                            .transpose(0, 2, 1)
                        )
                        lft, up = max(x0, left), max(y0, top)
                        end, down = min(x0 + pw, left + tw), min(y0 + ph, top + th)
                        pair[up - top : down - top, lft - left : end - left] = data[
                            up - y0 : down - y0, lft - x0 : end - x0
                        ]
                if not np.isfinite(pair).all():
                    raise ValueError("逆序样本异常")
                delta = pair.astype(np.float64) - a
                square += np.sum(delta * delta)
                largest = max(largest, np.abs(delta).max())
                different += np.count_nonzero(delta)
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
        if other:
            print(
                "cross-size RMSE" if alternate else "order RMSE",
                np.sqrt(square / (w * h * 3)),
                "max",
                largest,
                "different channels",
                different,
            )
        return preview


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("image", type=Path)
    p.add_argument("preview", type=Path)
    p.add_argument("--scale", type=int, required=True)
    compare = p.add_mutually_exclusive_group()
    compare.add_argument("--opposite", type=Path)
    compare.add_argument("--alternate", type=Path)
    args = p.parse_args()
    x = np.clip(
        check(
            args.image,
            args.scale,
            args.opposite or args.alternate,
            args.alternate is not None,
        ),
        0,
        1,
    )
    with args.preview.open("xb") as dest:
        Image.fromarray(
            np.rint(
                np.where(x <= 0.0031308, x * 12.92, 1.055 * x ** (1 / 2.4) - 0.055)
                * 255
            ).astype("uint8")
        ).save(dest, format="PNG")
