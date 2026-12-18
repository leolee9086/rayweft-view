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


def launch(exe, model, timeout, gpu_timing=False, *, cache=None):
    env = os.environ.copy()
    if cache is not None:
        root, pipeline, _, _ = cache
        env["RAYWEFT_CACHE"] = str(root)
        env["THREERT_PIPELINE_CACHE"] = str(pipeline)
        env["THREERT_CACHE_LOG"] = "1"
        env.pop("RAYWEFT_NO_SKP_CACHE", None)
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
    if cache is not None:
        _, _, asset_hit, expected_bytes = cache
        asset_status = "hit" if asset_hit else "stored"
        verified = re.findall(r"(?m)^pipeline_cache_verified_bytes=(\d+)\r?$", text)
        written = re.findall(r"(?m)^pipeline_cache_written_bytes=(\d+)\r?$", text)
        if (
            f"skp_cache={asset_status}" not in text
            or verified != [str(expected_bytes)]
            or "albedo_gpu" not in row
            or (not expected_bytes and (len(written) != 1 or int(written[0]) == 0))
        ):
            raise RuntimeError("缓存状态或贴图阶段不符合实验条件：\n" + text)
        row["verified_bytes"] = expected_bytes
        row["written_bytes"] = int(written[-1]) if written else 0
    elif "skp_cache=hit" not in text and model.suffix.lower() == ".skp":
        raise RuntimeError("SKP 未命中缓存，不能纳入重开分位数")
    # 调用时长不是相对进程的里程碑，不叠加外部启动偏移；多次配置只取第一次。
    for segment in re.findall(r"(?m)^gpu_timing (.*)$", text):
        for name, value in re.findall(r"([a-z_]+)_us=(\d+)", segment):
            row.setdefault("duration_" + name, int(value) / 1000)
    # 设备级的内核组装和着色模块创建在管线前执行。旧版缺少这两项时留空。
    for label, wesl, shader in re.findall(
        r"(?m)^kernel_module=([a-z_-]+) wesl_us=([0-9]+) shader_us=([0-9]+)\r?$", text
    ):
        prefix = "duration_" + label.replace("-", "_")
        row.setdefault(prefix + "_wesl", int(wesl) / 1000)
        row.setdefault(prefix + "_shader", int(shader) / 1000)
    return row


def matrix(opts, output):
    # 两份资产目录、两份管线目录交叉使用。每轮四进程，无复制或删除缓存。
    # 00 播种，01/10 各自创建另一份缓存；11 使用两份初始缓存。
    with tempfile.TemporaryDirectory(dir=opts.output.resolve().parent) as temp:
        for cycle in range(opts.runs):
            base = Path(temp) / str(cycle)
            first = base / "initial"
            second = base / "alternate"
            pipes = [first / "pipelines", second / "pipelines"]
            for folder in pipes:
                folder.mkdir(parents=True)
            size = 0
            middle = [(False, True), (True, False)]
            if cycle % 2:
                middle.reverse()
            for asset, pipe in [(False, False), *middle, (True, True)]:
                case = {"cycle": cycle + 1, "asset_hit": asset, "pipeline_hit": pipe}
                root = second if pipe and not asset else first
                folder = pipes[1] if asset and not pipe else pipes[0]
                try:
                    row = launch(
                        opts.exe.resolve(),
                        opts.model.resolve(),
                        opts.timeout,
                        opts.gpu_timing,
                        cache=(root, folder, asset, size if pipe else 0),
                    )
                except RuntimeError as error:
                    print(
                        json.dumps({**case, "error": str(error)}),
                        file=output,
                        flush=True,
                    )
                    raise
                if folder == pipes[0] and row["written_bytes"]:
                    size = row["written_bytes"]
                sample = {**case, **row}
                print(json.dumps(sample), file=output, flush=True)
                print(sample, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument(
        "--exe", type=Path, default=Path("target/release/rayweft-view.exe")
    )
    parser.add_argument("--runs", type=int)
    parser.add_argument(
        "--cache-matrix",
        action="store_true",
        help="带贴图 SKP 的四种缓存组合，默认一轮",
    )
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument(
        "--gpu-timing", action="store_true", help="分列内核、驱动与实例调用持续时间"
    )
    opts = parser.parse_args()
    if opts.runs is None:
        opts.runs = 1 if opts.cache_matrix else 30
    if opts.cache_matrix and opts.model.suffix.lower() != ".skp":
        parser.error("矩阵仅适用于带贴图的 SKP")
    if opts.runs < 1:
        parser.error("次数必须大于零")
    rows = []
    with opts.output.open("x", encoding="utf-8") as output:
        if opts.cache_matrix:
            matrix(opts, output)
            return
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
