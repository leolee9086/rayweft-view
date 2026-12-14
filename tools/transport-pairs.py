"""双种子线性 RGB 误差分解；跨实现的差异包括 BSDF/几何语义差异，不是绝对真值。"""

import argparse
import json
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def load(path):
    a = OpenEXR.File(str(path)).channels()["RGB"].pixels.astype(np.float64)
    if a.ndim != 3 or a.shape[2] != 3 or not np.isfinite(a).all():
        raise ValueError(f"线性RGB无效：{path}")
    return a


def stats(ref, trial):
    # 两次独立估计的半差 RMS 估计二者均值的噪声底，而非单次运行标准差。
    # 交叉乘积消除两侧独立零均值采样噪声的期望贡献，保留有限样本下可能的负值。
    d = trial - ref
    mean = d.mean(axis=0)
    return {
        "reference": float(ref.mean()),
        "candidate": float(trial.mean()),
        "bias": float(mean.mean()),
        "rmse": float(np.sqrt(np.mean(mean**2))),
        "reference_floor": float(np.sqrt(np.mean((ref[0] - ref[1]) ** 2)) / 2),
        "candidate_floor": float(np.sqrt(np.mean((trial[0] - trial[1]) ** 2)) / 2),
        "cross_mse": float(np.mean(d[0] * d[1])),
    }


def run(args):
    if len({p.resolve() for p in args.reference}) != 2:
        raise ValueError("参考图不能重复")
    ref = np.stack([load(p) for p in args.reference])
    _, h, w, _ = ref.shape
    regions = {"full": (slice(None), slice(None))}
    for x, y, r, b in args.roi:
        if not (0 <= x < r <= w and 0 <= y < b <= h):
            raise ValueError("区域越界")
        regions[f"{x},{y}:{r},{b}"] = (slice(y, b), slice(x, r))

    def display(a):
        x = np.clip(a, 0, 1)
        return np.where(x <= 0.0031308, x * 12.92, 1.055 * x ** (1 / 2.4) - 0.055)

    rows = []
    camera = None
    for pair in args.pair:
        records = [
            json.loads((p / "result.json").read_text(encoding="utf8")) for p in pair
        ]
        if records[0]["seed"] == records[1]["seed"]:
            raise ValueError("候选需独立种子")
        for m in records:
            key = [
                m[k]
                for k in (
                    "size",
                    "eye",
                    "target",
                    "vertical_fov",
                    "uniform_sky",
                    "surfaces",
                )
            ]
            key.extend((m.get("timing_version", 1), m.get("pilot_frames", 0)))
            if camera is None:
                camera = key
            if key != camera or not m["linear"].startswith("native-path-mean-before"):
                raise ValueError("相机、场景或信号阶段不一致")
        a = np.stack([load(p / "sample-mean.exr") for p in pair])
        if a.shape != ref.shape:
            raise ValueError("画幅不一致")
        report = {
            name: stats(ref[:, ys, xs], a[:, ys, xs])
            for name, (ys, xs) in regions.items()
        }
        print(
            json.dumps(
                {
                    "pair": [str(p) for p in pair],
                    "sample_interfaces": [
                        m.get("sample_interfaces", False) for m in records
                    ],
                    "transmission_budget": [
                        m.get("transmission_budget", 0) for m in records
                    ],
                    "ms": [m["render_wait_ms"] for m in records],
                    "regions": report,
                }
            )
        )
        signed = (a - ref).mean(axis=(0, 3)) * args.gain
        error = np.stack((signed, np.zeros_like(signed), -signed), axis=2)
        rows.append(
            np.hstack([display(ref.mean(0)), display(a.mean(0)), np.clip(error, 0, 1)])
        )
    with args.output.open("xb") as f:
        Image.fromarray(np.rint(np.vstack(rows) * 255).astype("uint8")).save(
            f, format="PNG"
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--reference", type=Path, nargs=2, required=True)
    p.add_argument("--pair", action="append", nargs=2, type=Path, required=True)
    p.add_argument(
        "--roi",
        action="append",
        nargs=4,
        type=int,
        default=[],
        help="左上、右下（不含）",
    )
    p.add_argument("--gain", type=float, default=4)
    run(p.parse_args())
