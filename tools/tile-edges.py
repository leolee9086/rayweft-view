"""按实际像素比较跨块梯度与两侧相邻梯度；这只能发现异常跳变，不代替同快照重叠验证。"""

import argparse
import runpy
from pathlib import Path

import numpy as np

header = runpy.run_path(str(Path(__file__).with_name("check-tiles.py")))["header"]


def edges(rows, side):
    result = np.zeros((2, 3), dtype=np.float64)
    top = {}
    left = None
    for x, y, a in rows:
        for i, prev, curr in (
            (0, left if x else None, a.transpose(1, 0, 2)),
            (1, top.get(x), a),
        ):
            if prev is not None and len(curr) > 1:
                result[i] += np.array(
                    [
                        np.abs(prev[-1] - curr[0]).sum(dtype=np.float64),
                        0.5
                        * (
                            np.abs(prev[-1] - prev[-2]).sum(dtype=np.float64)
                            + np.abs(curr[0] - curr[1]).sum(dtype=np.float64)
                        ),
                        curr[0].size,
                    ]
                )
        top[x] = a[-2:].copy()
        left = a[:, -2:].transpose(1, 0, 2).copy()
    for name, (boundary, adjacent, n) in zip(("x", "y"), result, strict=True):
        if n:
            print(
                name,
                side,
                int(n),
                boundary / n,
                adjacent / n,
                boundary / adjacent if adjacent else None,
            )


def tiles(f, w, h, tx, ty, nx, offsets):
    for i, offset in enumerate(offsets):
        x, y = i % nx, i // nx
        tw, th = min(tx, w - x * tx), min(ty, h - y * ty)
        f.seek(offset + 20)
        yield (
            x,
            y,
            np.frombuffer(f.read(tw * th * 12), dtype="<f4")
            .reshape(th, 3, tw)
            .transpose(0, 2, 1),
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("input", type=Path)
    with p.parse_args().input.open("rb") as f:
        info = header(f)
        edges(tiles(f, *info), info[2:4])
