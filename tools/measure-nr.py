"""用同一住宅并发启动独立进程。仅隔离 NR 的驱动模块缓存，不清系统缓存。"""

import argparse
import json
import math
import os
import re
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def sample(tag):
    env = dict(
        os.environ,
        RAYWEFT_NR_CACHE=str(root),
        RAYWEFT_OPEN_NR="1",
        RAYWEFT_TEST_FRAME_SWITCH="1",
    )
    for name in ("RAYWEFT_NR_INPUT_PROBE", "RAYWEFT_TEST_PREPARE"):
        env.pop(name, None)
    log = root / (tag + ".log")
    with log.open("xb") as stream:
        result = subprocess.run(
            [args.exe, "--smoke-rt", args.scene, root / (tag + ".png")],
            stdout=stream,
            stderr=subprocess.STDOUT,
            env=env,
            timeout=90,
            check=False,
        )
    result.check_returncode()
    text = log.read_text(encoding="utf-8", errors="replace")
    times = [int(v) for v in re.findall(r"nr_native_us=([0-9]+)", text)]
    end = int(re.search(r"nr_handoff_us=([0-9]+)", text)[1])
    switches = re.findall(
        r"frame_switch=([1-4]) active=(true|false) output=(true|false) switch_gpu_us=([0-9]+)",
        text,
    )
    states = ["true", "false", "true", "false"]
    if len(times) < 2 or [(i, a, b) for i, a, b, _ in switches] != [
        (str(i + 1), v, v) for i, v in enumerate(states)
    ]:
        raise RuntimeError(f"缺少原生帧或增强状态不正确: {log}")
    # 最后一段包含首个增强帧提交，不能只统计后台等待期。
    gaps = sorted(b - a for a, b in zip(times, times[1:] + [end]))

    def percentile(p):
        return gaps[math.ceil(len(gaps) * p) - 1] / 1000

    return {
        "tag": tag,
        "native_frames": len(times),
        "native_submit_ms": times[0] / 1000,
        "p50_ms": percentile(0.5),
        "p95_ms": percentile(0.95),
        "max_ms": gaps[-1] / 1000,
        "handoff_gap_ms": (end - times[-1]) / 1000,
        "switch_gpu_ms": [int(t) / 1000 for _, _, _, t in switches],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument(
        "--exe", type=Path, default=Path("target/release/rayweft-view.exe")
    )
    parser.add_argument("--instances", type=int, choices=range(1, 5), default=2)
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    with (
        ThreadPoolExecutor(args.instances) as pool,
        (root / "results.jsonl").open("x", encoding="utf-8") as f,
    ):
        for state in ("empty", "reopen"):
            for item in pool.map(
                sample, [f"{state}-{n}" for n in range(args.instances)]
            ):
                row = json.dumps(item)
                print(row, flush=True)
                print(row, file=f, flush=True)
