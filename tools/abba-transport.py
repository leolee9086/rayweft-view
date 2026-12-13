"""分析独立种子各自的 ABBA 实验，按单次图像报告等时误差，不把重复当独立样本。"""

import argparse
import json
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def load(path):
    a = OpenEXR.File(str(path)).channels()["RGB"].pixels.astype(np.float64)
    if a.ndim != 3 or a.shape[-1] != 3 or not np.isfinite(a).all():
        raise ValueError(path)
    return a


def run(args):
    if args.reference[0].resolve() == args.reference[1].resolve():
        raise ValueError("参考重复")
    a, b = map(load, args.reference)
    if a.shape != b.shape:
        raise ValueError("参考尺寸不一致")
    ref = (a + b) * 0.5
    print(
        json.dumps(
            {"reference_mean_noise_rms": float(np.sqrt(np.mean((a - b) ** 2)) * 0.5)}
        )
    )
    seeds = set()
    baseline = None
    totals = {"A": [], "B": []}
    images = {k: np.zeros_like(ref) for k in totals}
    for prefix in args.prefix:
        group = {"A": [], "B": []}
        seed = None
        for i, key in enumerate("ABBA"):
            folder = prefix.with_name(f"{prefix.name}-{i}{key}")
            m = json.loads((folder / "result.json").read_text(encoding="utf8"))
            if seed is None:
                seed = m["seed"]
            if (
                seed != m["seed"]
                or not m["resident"]
                or not m["budget_ms"]
                or m["frames"] >= m["frame_cap"]
                or m["render_wait_ms"] < m["budget_ms"]
            ):
                raise ValueError(f"非等时常驻实验：{folder}")
            contract = [
                m[k]
                for k in (
                    "size",
                    "eye",
                    "target",
                    "vertical_fov",
                    "bounds",
                    "uniform_sky",
                    "surfaces",
                    "approx",
                    "bounce_cap",
                    "sample_interfaces",
                    "aperture",
                    "signals",
                    "budget_ms",
                    "pilot_frames",
                    "linear",
                )
            ]
            if baseline is None:
                baseline = contract
            if contract != baseline or m["transmission_budget"] != (
                args.extra if key == "B" else 0
            ):
                raise ValueError(f"控制变量不一致：{folder}")
            x = load(folder / "sample-mean.exr")
            if x.shape != ref.shape:
                raise ValueError("画幅不匹配")
            row = [
                m["frames"],
                m["render_wait_ms"],
                np.sqrt(np.mean((x - ref) ** 2)),
                np.mean(x - ref),
            ]
            group[key].append(row)
            totals[key].append(row)
            images[key] += x
        if seed in seeds:
            raise ValueError("种子重复")
        seeds.add(seed)
        print(json.dumps({"seed": seed, "runs": group}))
    print(
        json.dumps(
            {
                "columns": ["frames", "ms", "rmse", "bias"],
                "mean": {k: np.mean(v, axis=0).tolist() for k, v in totals.items()},
            }
        )
    )

    # 仅展示参考、A、B各自均值；表格误差仍由各次独立输出计算。
    def display(x):
        x = np.clip(x, 0, 1)
        return np.where(x <= 0.0031308, 12.92 * x, 1.055 * x ** (1 / 2.4) - 0.055)

    panel = np.hstack(
        [display(ref), *(display(images[k] / len(totals[k])) for k in totals)]
    )
    with args.output.open("xb") as f:
        Image.fromarray(np.rint(panel * 255).astype("uint8")).save(f, format="PNG")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--reference", nargs=2, type=Path, required=True)
    p.add_argument("--prefix", nargs="+", type=Path, required=True)
    p.add_argument("--extra", type=int, required=True)
    run(p.parse_args())
