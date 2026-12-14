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
    if args.roi:
        x0, y0, x1, y1 = args.roi
        if not 0 <= x0 < x1 <= ref.shape[1] or not 0 <= y0 < y1 <= ref.shape[0]:
            raise ValueError("区域越界")
        region = np.s_[y0:y1, x0:x1]
    else:
        region = np.s_[:, :]
    print(
        json.dumps(
            {
                "roi": args.roi,
                "roi_mean": float(ref[region].mean()),
                "roi_reference_floor": float(
                    np.sqrt(np.mean((a[region] - b[region]) ** 2)) * 0.5
                ),
            }
        )
    )
    variable = "aperture" if args.aperture else "transmission_budget"
    profile = {"A": [4, True, False, 0], "B": [8, False, True, 8]}
    settings = ("bounce_cap", "fast_bounce", "sample_interfaces", "transmission_budget")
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
                    "frame_cap",
                    "transmission_budget" if args.aperture else "aperture",
                    "signals",
                    "budget_ms",
                    "pilot_frames",
                    "linear",
                )
            ]
            # 旧版预算包含先导帧，不能与只计生产采样的新结果拼成一组。
            contract.append(m.get("timing_version", 1))
            if args.photo:
                if [m[k] for k in settings] != profile[key] or m[
                    "aperture"
                ] is not None:
                    raise ValueError(f"成片档配置不一致：{folder}")
            else:
                contract.extend(
                    [m["bounce_cap"], m.get("fast_bounce"), m["sample_interfaces"]]
                )
            if baseline is None:
                baseline = contract
            expected = (
                (args.aperture if key == "B" else None)
                if args.aperture
                else (args.extra if key == "B" else 0)
            )
            if args.photo:
                expected = profile[key][-1]
            actual = m[variable]
            match = (
                actual == expected
                if expected is None or actual is None
                else np.array_equal(np.float32(expected), np.float32(actual))
            )
            if contract != baseline or not match:
                raise ValueError(f"控制变量不一致：{folder}")
            x = load(folder / "sample-mean.exr")
            if x.shape != ref.shape:
                raise ValueError("画幅不匹配")
            row = [
                m["frames"],
                m["render_wait_ms"],
                np.sqrt(np.mean((x - ref) ** 2)),
                np.mean(x - ref),
                np.sqrt(np.mean((x[region] - ref[region]) ** 2)),
                np.mean(x[region] - ref[region]),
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
                "columns": ["frames", "ms", "rmse", "bias", "roi_rmse", "roi_bias"],
                **(
                    {"profile": profile, "fields": settings, "variable": "photo"}
                    if args.photo
                    else {"variable": variable, "B": args.aperture or args.extra}
                ),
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
    var = p.add_mutually_exclusive_group(required=True)
    var.add_argument("--photo", action="store_true")
    var.add_argument("--extra", type=int, choices=range(1, 17))
    var.add_argument("--aperture", type=float, nargs=10)
    p.add_argument("--roi", type=int, nargs=4, help="左上至右下，不含右下边界")
    run(p.parse_args())
