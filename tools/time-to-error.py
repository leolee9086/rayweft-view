"""复用 ABBA 控制变量校验。报告离散预算阶梯最早稳定达标时间，不插值、不外推。"""

import argparse
import json
import subprocess
import sys
from pathlib import Path

import numpy as np
from PIL import Image


def first_stable(errors, threshold):
    # 只有该预算和所有更高预算的两次重复均达标才算通过。
    worst = np.max(errors, axis=1)
    good = np.flatnonzero(np.maximum.accumulate(worst[::-1])[::-1] <= threshold)
    return int(good[0]) if good.size else None


def run(args):
    if (
        len(args.prefix) < 2
        or not 0 < args.threshold < float("inf")
        or len(set(args.ms)) != len(args.ms)
        or min(args.ms) <= 0
    ):
        raise ValueError("需要至少两个种子、正阈值与互异正预算")
    args.output.mkdir(parents=True, exist_ok=False)
    ladder = sorted(args.ms)
    runs = {}
    contract = None
    panels = []
    for ms in ladder:
        prefixes = [p.with_name(f"{p.name}-{ms}") for p in args.prefix]
        # 跨预算不允许偷换场景或路径策略。组内 A/B 校验交给 abba-transport。
        for p in prefixes:
            m = json.loads(
                (p.with_name(p.name + "-0A") / "result.json").read_text(encoding="utf8")
            )
            key = [
                m[k]
                for k in (
                    "eye",
                    "target",
                    "bounds",
                    "size",
                    "surfaces",
                    "aperture",
                    "approx",
                    "vertical_fov",
                    "uniform_sky",
                    "bounce_cap",
                    "sample_interfaces",
                    "linear",
                    "signals",
                    "pilot_frames",
                    "frame_cap",
                )
            ]
            key.extend((m.get("fast_bounce"), m.get("timing_version", 1)))
            if contract is None:
                contract = key
            if key != contract or m["budget_ms"] != ms:
                raise ValueError(f"不一致的阶梯任务 {p}")
        panel = args.output / f"{ms}.png"
        cmd = [
            sys.executable,
            Path(__file__).with_name("abba-transport.py"),
            panel,
            "--reference",
            *args.reference,
            "--prefix",
            *prefixes,
            *(["--photo"] if args.photo else ["--extra", str(args.extra)]),
        ]
        raw = subprocess.check_output(cmd)
        (args.output / f"{ms}.jsonl").write_bytes(raw)
        rows = [json.loads(line) for line in raw.splitlines()]
        floor = rows[0]["reference_mean_noise_rms"]
        seeds = {r["seed"]: r["runs"] for r in rows if "seed" in r}
        if runs and seeds.keys() != next(iter(runs.values())).keys():
            raise ValueError("阶梯种子不一致")
        runs[ms] = seeds
        with Image.open(panel) as im:
            panels.append(np.asarray(im.convert("RGB")))
    print(
        json.dumps(
            {"threshold": args.threshold, "reference_floor": floor, "budget_ms": ladder}
        )
    )
    for case in ["A", "B"]:
        a = np.array([[r[case] for _, r in sorted(runs[ms].items())] for ms in ladder])
        hit = first_stable(a[:, :, :, 2].reshape(len(ladder), -1), args.threshold)
        print(
            json.dumps(
                {
                    "case": case,
                    "mean_rmse": a[:, :, :, 2].mean((1, 2)).tolist(),
                    "worst_rmse": a[:, :, :, 2].max((1, 2)).tolist(),
                    "first_stable_budget_ms": None if hit is None else ladder[hit],
                    "actual_ms_range": None
                    if hit is None
                    else [float(a[hit, :, :, 1].min()), float(a[hit, :, :, 1].max())],
                }
            )
        )
    Image.fromarray(np.vstack(panels)).save(args.output / "comparison.png")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--prefix", nargs="+", type=Path, required=True)
    p.add_argument("--ms", nargs="+", type=int, required=True)
    p.add_argument("--reference", nargs=2, type=Path, required=True)
    p.add_argument("--threshold", type=float, required=True)
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--extra", type=int)
    mode.add_argument("--photo", action="store_true")
    run(p.parse_args())
