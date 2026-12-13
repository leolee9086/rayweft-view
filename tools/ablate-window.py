"""单变量控制双室采光实验。先运行 window-lab.py。依赖 NumPy 与 OpenEXR。"""

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

import numpy as np
import OpenEXR

# 不在同进程切换全局种子。关闭功能仅用于归因，绝不改变实际产品设置。
variants = {
    "base": {},
    "no_reuse": {"INDIRECT_REUSE": 0},
    "full_bounce": {"FAST_BOUNCE": 0},
    "fixed_cache": {"ADAPTIVE_CACHE": 0},
    "no_cache": {"CACHE": 0},
    "full_path": {"CACHE": 0, "FAST_BOUNCE": 0},
}
seeds = (24301, 32791, 44201, 55603)


def render(args, variant, seed):
    name = f"{args.room}-{variant}-{seed}-{args.frames}-b{args.depth}"
    dest = args.root / name
    env = {k: v for k, v in os.environ.items() if not k.startswith("THREERT_")}
    env.update({"THREERT_" + k: str(v) for k, v in variants[variant].items()})
    env["THREERT_SEED"] = str(seed)
    command = [
        sys.executable,
        Path(__file__).with_name("render-frame.py"),
        args.source / (args.room + ".glb"),
        args.root,
        name,
        "--uniform-sky",
        "1",
        "--eye",
        "0",
        "1.5",
        "-0.25",
        "--target",
        "0",
        "1.5",
        "-2",
        "--sample-stats",
        "--pilot-frames",
        str(args.pilot_frames),
        "--frames",
        str(args.frames),
        "--width",
        "320",
        "--height",
        "180",
        "--bounce-cap",
        str(args.depth),
    ]
    if args.budget_ms:
        command.extend(["--budget-ms", str(args.budget_ms)])
    if args.aperture:
        command.extend(
            [
                "--aperture",
                "0",
                "1.5",
                "2",
                "1",
                "0",
                "0",
                "0",
                "0.75",
                "0",
                str(args.aperture),
            ]
        )
    with (args.root / (name + ".log")).open("xb") as log:
        subprocess.run(
            command,
            env=env,
            check=True,
            stdout=log,
            stderr=subprocess.STDOUT,
            timeout=180,
        )
    record = json.loads((dest / "result.json").read_text(encoding="utf8"))
    if record["seed"] != seed:
        raise ValueError("种子未生效")

    def pixels(channel):
        data = OpenEXR.File(str(dest / (channel + ".exr"))).channels()["RGB"].pixels
        if data.shape != (180, 320, 3) or not np.isfinite(data).all():
            raise ValueError("无效 EXR")
        return data.mean(axis=2, dtype=np.float64)

    rgb = pixels("sample-mean")
    temporal = pixels("sample-variance")[75:105, 145:175].mean()
    return rgb, temporal, record["render_wait_ms"], record["frames"]


def run(args):
    args.root.mkdir(parents=True, exist_ok=False)
    ref = {"double": 0.00471716, "window": 0.04628158}[args.room]
    for variant in args.variants:
        trials = [render(args, variant, s) for s in seeds[: args.trials]]
        images = np.stack([t[0] for t in trials])
        center = images[:, 75:105, 145:175].mean(axis=(1, 2))
        blocks = images.reshape(len(trials), 9, 20, 16, 20).mean(axis=(2, 4))
        result = {
            "room": args.room,
            "variant": variant,
            "frame_cap": args.frames,
            "frames": [t[3] for t in trials],
            "budget_ms": args.budget_ms,
            "pilot_frames": args.pilot_frames,
            "aperture": args.aperture,
            "cap": args.depth,
            "seeds": seeds[: args.trials],
            "center": center.tolist(),
            "bias_pct": 100 * (center.mean() / ref - 1),
            "pixel_rms": np.sqrt(images.var(axis=0, ddof=1).mean()),
            "block_rms": np.sqrt(blocks.var(axis=0, ddof=1).mean()),
            "temporal_var": np.mean([t[1] for t in trials]),
            "render_ms": [t[2] for t in trials],
        }
        line = json.dumps(result)
        print(line, flush=True)
        with (args.root / "summary.jsonl").open("a", encoding="utf8") as out:
            print(line, file=out)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("root", type=Path)
    p.add_argument("--room", choices=["double", "window"], default="double")
    p.add_argument(
        "--variants", nargs="+", choices=list(variants), default=list(variants)
    )
    p.add_argument("--frames", type=int, default=128)
    p.add_argument("--depth", type=int, default=4)
    p.add_argument("--trials", type=int, choices=[2, 3, 4], default=4)
    p.add_argument("--pilot-frames", type=int, default=0)
    p.add_argument("--aperture", type=float, default=0.0)
    p.add_argument("--budget-ms", type=int)
    run(p.parse_args())
