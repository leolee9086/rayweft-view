"""启动独立进程，外部计时至窗口、GPU 完成帧。正常工作模式不含测量屏障。"""

import argparse
import json
import math
import os
import re
import subprocess
import tempfile
import time
from pathlib import Path


def launch(exe, model, timeout, gpu_timing=False):
    env = os.environ.copy()
    if gpu_timing:
        env["THREERT_GPU_TIMING"] = "1"
    # Windows 的 TimeoutExpired 默认不保留管道内容，用临时文件保留最后一条进度。
    with tempfile.TemporaryFile() as log:
        start = time.time_ns() // 1000
        try:
            result = subprocess.run(
                [exe, "--measure-open", model],
                check=False,
                env=env,
                stdout=log,
                stderr=subprocess.STDOUT,
                timeout=timeout,
            )
        except subprocess.TimeoutExpired as exc:
            log.seek(0)
            raise RuntimeError(log.read().decode("utf-8", errors="replace")) from exc
        log.seek(0)
        result.stdout = log.read()
        result.stderr = b""
    text = result.stdout.decode("utf-8", errors="replace")
    matches = dict(re.findall(r"(?m)^([a-z_]+)_us=(\d+)\r?$", text))
    required = {"epoch", "window", "model_gpu", "motion_gpu", "rt_gpu"}
    if result.returncode or not required.issubset(matches):
        raise RuntimeError(text + result.stderr.decode("utf-8", errors="replace"))
    startup = int(matches.pop("epoch")) - start
    if startup < 0:
        raise RuntimeError("外部系统时钟回拨")
    row = {key: (int(value) + startup) / 1000 for key, value in matches.items()}
    if "skp_cache=hit" not in text and model.suffix.lower() == ".skp":
        raise RuntimeError("SKP 未命中缓存，不能纳入重开分位数")
    # 调用时长不是相对进程的里程碑，不叠加外部启动偏移；多次配置只取第一次。
    for segment in re.findall(r"(?m)^gpu_timing (.*)$", text):
        for name, value in re.findall(r"([a-z_]+)_us=(\d+)", segment):
            row.setdefault("duration_" + name, int(value) / 1000)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument(
        "--exe", type=Path, default=Path("target/release/rayweft-view.exe")
    )
    parser.add_argument("--runs", type=int, default=30)
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument(
        "--gpu-timing", action="store_true", help="分列驱动与实例调用持续时间"
    )
    opts = parser.parse_args()
    if opts.runs < 1:
        parser.error("次数必须大于零")
    rows = []
    with opts.output.open("x", encoding="utf-8") as output:
        for i in range(opts.runs):
            try:
                row = launch(
                    opts.exe.resolve(),
                    opts.model.resolve(),
                    opts.timeout,
                    opts.gpu_timing,
                )
            except RuntimeError as error:
                print(
                    json.dumps({"run": i + 1, "error": str(error)}),
                    file=output,
                    flush=True,
                )
                raise
            rows.append(row)
            print(json.dumps(dict(run=i + 1, **row)), file=output, flush=True)
    for key in sorted(set().union(*rows)):
        values = sorted(row[key] for row in rows if key in row)
        n = len(values)
        print(
            f"{key}: n={n}/{opts.runs} p50={values[math.ceil(n * 0.5) - 1]:.2f}ms p95={values[math.ceil(n * 0.95) - 1]:.2f}ms"
        )


if __name__ == "__main__":
    main()
