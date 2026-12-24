"""在 Windows 上逐幅测量正式成片，用独立解码器遍历所有像素。"""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import Imath
import numpy as np
import OpenEXR
from PIL import Image
import psutil

import ctypes as ct
from ctypes import byref, c_uint32, c_void_p

class CounterItem(ct.Structure):
    _fields_ = [("name",ct.c_wchar_p), ("status",c_uint32), ("value",ct.c_int64)]

class Dedicated:
    """Windows WDDM 进程专用显存，按 PID 汇总各适配器，不拿全卡增量冒充峰值。"""
    def __init__(self):
        self.pdh = ct.WinDLL("pdh.dll")
        self.query, self.counter = c_void_p(), c_void_p()
        self.check(self.pdh.PdhOpenQueryW(None, None, byref(self.query)))
        try:
            path = r"\GPU Process Memory(*)\Dedicated Usage"
            self.check(self.pdh.PdhAddEnglishCounterW(self.query, path, None, byref(self.counter)))
        except Exception:
            self.close()
            raise

    def close(self):
        self.check(self.pdh.PdhCloseQuery(self.query))

    @staticmethod
    def check(code):
        if code:
            raise OSError(f"PDH error {code & 0xffffffff:#x}")

    def sample(self, pid):
        self.check(self.pdh.PdhCollectQueryData(self.query))
        n, count = c_uint32(), c_uint32()
        read = self.pdh.PdhGetFormattedCounterArrayW
        fmt = 0x400  # PDH_FMT_LARGE
        status = read(self.counter, fmt, byref(n), byref(count), None)
        if status & 0xffffffff != 0x800007d2:  # PDH_MORE_DATA
            self.check(status)
        buf = ct.create_string_buffer(n.value)
        self.check(read(self.counter, fmt, byref(n), byref(count), buf))
        items = (CounterItem * count.value).from_buffer(buf)
        return sum(i.value for i in items if i.status in (0, 1) and i.name.startswith(f"pid_{pid}_"))


def measured(command, log, cwd, env):
    gpu = Dedicated()
    # 物理盘计数包含其他进程及异步写回，不归因到当前进程；与卷空间变化分开。
    disk_start = psutil.disk_io_counters(perdisk=True, nowrap=False)
    start = time.perf_counter()
    peak_rss = peak_gpu = samples = 0
    free = floor = shutil.disk_usage(cwd).free
    try:
        with log.open("xb") as out, subprocess.Popen(command, stdout=out, stderr=subprocess.STDOUT,
                                                       env=env, cwd=cwd) as proc:
            app = psutil.Process(proc.pid)
            while proc.poll() is None:
                try:
                    peak_rss = max(peak_rss, app.memory_info().peak_wset)
                except psutil.NoSuchProcess:
                    break
                peak_gpu = max(peak_gpu, gpu.sample(proc.pid))
                floor = min(floor, shutil.disk_usage(cwd).free)
                samples += 1
                try:
                    proc.wait(timeout=0.1)
                except subprocess.TimeoutExpired:
                    continue
        if proc.returncode:
            raise RuntimeError(f"子进程失败 {proc.returncode}：{log}")
    finally:
        gpu.close()
    if not peak_gpu or not peak_rss:
        raise RuntimeError("没有获得实际 GPU 或进程内存计数")
    elapsed = time.perf_counter() - start
    disks = {}
    for drive, end in psutil.disk_io_counters(perdisk=True, nowrap=False).items():
        if drive in disk_start:
            before = disk_start[drive]
            if end.read_bytes >= before.read_bytes and end.write_bytes >= before.write_bytes:
                disks[drive] = dict(read=end.read_bytes-before.read_bytes, write=end.write_bytes-before.write_bytes)
    return dict(seconds=elapsed, observations=samples, system_disk_bytes=disks,
                peak_working_set=peak_rss, sampled_dedicated=peak_gpu,
                volume_delta_bytes=free-floor)


@contextmanager
def open_linear(path, size, meta):
    w, h = size
    exr = OpenEXR.InputFile(str(path))
    try:
        head = exr.header()
        assert exr.isComplete() and json.loads(head["comments"]) == meta
        for key in ("dataWindow", "displayWindow"):
            box = head[key]
            assert (box.min.x, box.min.y, box.max.x, box.max.y) == (0, 0, w-1, h-1)
        f32 = Imath.PixelType(Imath.PixelType.FLOAT)
        assert set(head["channels"]) == {"R", "G", "B"}
        assert all(c.type == f32 for c in head["channels"].values())
        yield exr, f32
    finally:
        exr.close()


def read_linear(path, size, meta):
    w, h = size
    with open_linear(path, size, meta) as (exr, f32):
        total = np.zeros(3, dtype=np.float64)
        lo, hi = np.inf, -np.inf
        for top in range(0, h, 128):
            last = min(h, top+128)-1
            planes = exr.channels(["R", "G", "B"], f32, top, last)
            for i, plane in enumerate(planes):
                x = np.frombuffer(plane, dtype=np.float32)
                assert x.size == (last-top+1)*w and np.isfinite(x).all()
                total[i] += x.sum(dtype=np.float64)
                lo, hi = min(lo, float(x.min())), max(hi, float(x.max()))
        assert hi > lo and total.sum() > 0
        return dict(mean_rgb=(total/(w*h)).tolist(), minimum=lo, maximum=hi)


def cut_positions(size, paging):
    """仅测真实工作窗之间的边界，合并到同一工作窗的核心不再算接缝。"""
    if not paging:
        return [[], []]
    edge = paging["edge"]
    if "grid" not in paging:  # 旧版基准仍可独立重放。
        return [list(range(edge, n, edge)) for n in size]
    result = []
    for n, work, count in zip(size, paging["work"], paging["grid"], strict=True):
        assert 0 < work <= n and (n-work) % 8 == 0 and 0 < count <= n
        if edge is not None:
            halo = 80 + 16*paging["frames"]
            origins = [min(max(0, x-halo)//8*8, n-work) for x in range(0, n, edge)]
            cuts = [i*edge for i in range(1, len(origins)) if origins[i] != origins[i-1]]
        elif count == 1:
            assert work == n
            cuts = []
        else:
            origins = [8*(i*((n-work)//8)//(count-1)) for i in range(count)]
            assert origins[-1] + work == n and len(set(origins)) == count
            cuts = [(a+work+b)//2 for a, b in zip(origins, origins[1:])]
            for a, b, cut in zip(origins, origins[1:], cuts):
                assert min(cut-b, a+work-cut) >= 80 + 16*paging["frames"]
        assert len(cuts)+1 == count and cuts == sorted(set(cuts))
        result.append(cuts)
    return result


def cut_distance(length, positions):
    distance = np.full(length, 5, dtype=np.int8)
    for p in positions:
        lo, hi = max(1, p-4), min(length, p+5)
        distance[lo:hi] = np.minimum(distance[lo:hi], np.abs(np.arange(lo, hi)-p))
    return distance


def check_pngs(directory, size, meta):
    w, h = size
    # 只提升到本次本地生成的精确像素数，不全局关闭 Pillow 的炸弹保护。
    old = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = max(old or 0, w*h)
    try:
        with Image.open(directory / "display.png") as a, Image.open(directory / "replay.png") as b:
            for image in (a, b):
                assert image.mode == "RGB" and image.size == (w, h)
                assert json.loads(image.info["Rayweft"]) == meta
                image.load()
            cuts = cut_positions(size, meta["paging"])
            distances = [cut_distance(n, c) for n, c in zip(size, cuts)]
            # 相邻变化受真实物体边缘影响；同时报告附近 ±4 像素的平均变化。
            # 不能替代锁定世界缓存下的整帧、倒序逐像素验收。
            sums = np.zeros((2, 2, 2), dtype=np.float64)
            total = np.zeros(3, dtype=np.float64)
            diff_count = max_diff = 0
            prev = None
            for y in range(0, h, 128):
                box = (0, y, w, min(h, y+128))
                src = np.asarray(a.crop(box), dtype=np.int16)
                total += src.sum((0, 1), dtype=np.float64)
                delta = np.abs(src - np.asarray(b.crop(box), dtype=np.int16))
                diff_count += int(np.any(delta, axis=2).sum())
                max_diff = max(max_diff, int(delta.max()))
                rows = src if prev is None else np.concatenate([prev, src])
                prev = src[-1:].copy()
                for axis, data, start in [(0, rows, max(1, y)), (1, src, 1)]:
                    pair = np.swapaxes(data, axis, 0)
                    distance = distances[1-axis][start:start+len(pair)-1]
                    for kind, selected in enumerate([distance == 0, (distance > 0) & (distance <= 4)]):
                        ii = np.flatnonzero(selected)
                        jump = np.abs(pair[ii+1] - pair[ii])
                        sums[axis, kind] += [jump.sum(dtype=np.float64), jump.size]
            assert diff_count == max_diff == 0, (diff_count, max_diff)
            jumps = np.divide(sums[...,0], sums[...,1], out=np.zeros((2,2)), where=sums[...,1]>0)
            return dict(mean_rgb=(total/(w*h)).tolist(), different_pixels=diff_count, cuts=cuts,
                        max_difference=max_diff, row_cut_near=jumps[0].tolist(), col_cut_near=jumps[1].tolist())
    finally:
        Image.MAX_IMAGE_PIXELS = old


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", type=Path)
    parser.add_argument("out", type=Path, help="新建目录；既有文件一律不覆盖")
    parser.add_argument("--exe", type=Path, default=Path("target/release/rayweft-view.exe"))
    parser.add_argument("--size", type=int, nargs=2, required=True)
    parser.add_argument("--camera", required=True, help="JSON: [眼点 xyz, 目标 xyz, 垂直视角]")
    parser.add_argument("--frames", type=int, default=1)
    parser.add_argument("--seed", type=int, default=24301)
    parser.add_argument("--edge", type=int)
    parser.add_argument("--reverse", action="store_true")
    parser.add_argument("--budget-ms", type=int)
    args = parser.parse_args()
    eye, target, fov = json.loads(args.camera)
    root, exe = args.out.resolve(), args.exe.resolve(strict=True)
    root.mkdir(parents=True, exist_ok=False)
    dest = root / "result"
    w, h = args.size
    cmd = [exe, "--render", args.scene.resolve(strict=True), root, dest.name,
           "--width", str(w), "--height", str(h), "--frames", str(args.frames),
           "--eye", *map(str, eye), "--target", *map(str, target), "--vertical-fov", str(fov)]
    if args.edge is not None:
        cmd.extend(["--tile", str(args.edge)])
    if args.reverse:
        cmd.append("--reverse-tiles")
    if args.budget_ms is not None:
        cmd.extend(["--budget-ms", str(args.budget_ms)])
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAYWEFT_TEST_")}
    env.update(THREERT_SEED=str(args.seed), RAYWEFT_OPEN_NR="0")
    render = measured(cmd, root / "render.log", root, env)
    record = json.loads((dest / "result.json").read_bytes())
    meta = record["result"]
    assert record["size"] == meta["plan"]["size"] == args.size
    assert meta["stamp"]["complete"] and meta["stamp"]["step"] == record["frames"]
    assert meta["stamp"]["accumulated"] == meta["effective_history"] == record["frames"]
    assert record["budget_ms"] == args.budget_ms
    timed_out = args.budget_ms is not None and record["render_wait_ms"] >= args.budget_ms
    assert record["stop_reason"] == ("time_budget" if timed_out else "frame_cap")
    assert 1 <= record["frames"] <= args.frames
    if not timed_out:
        assert record["frames"] == args.frames
    if args.edge is not None or w*h > 4194304 or max(w, h) > 4096:
        paging = meta["paging"]
        assert paging["reverse"] == args.reverse
        assert paging["first_frame"] + paging["frames"] == record["frames"]
        if args.budget_ms is not None:
            assert paging["frames"] == 1
            assert record["budget_checks"] == record["frames"] == meta["stamp"]["version"]
        elif "grid" in paging:
            assert meta["stamp"]["version"] == 1
        assert paging["pilot_frames"] == record["pilot_frames"]
        if meta["plan"]["profile"]["cache"]:
            assert record["transport"]["radiance_cache"] == "frozen"
            assert record["pilot_frames"] > 0 and record["stage_ms"]["pilot"] > 0
            assert abs(record["stage_ms"]["pilot"] - record["pilot_ms"]) < .001
    assert not any(root.glob(".render-*"))
    print("render", args.size, render, record["stage_ms"], flush=True)
    linear = dest / "linear.exr"
    exr = read_linear(linear, args.size, meta)
    print("OpenEXR", exr, flush=True)
    env.update(THREERT_NO_GRAIN="1", THREERT_SEED="101")
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        isolated = Path(tmp) / "only.exr"
        shutil.copyfile(linear, isolated)
        replay = measured([exe, "--replay-display", isolated, dest / "replay.png"],
                          root / "replay.log", Path(tmp), env)
    png = check_pngs(dest, args.size, meta)
    report = dict(size=args.size, pixels=w*h, seed=args.seed, stamp=meta["stamp"],
                  paging=meta["paging"], pilot_ms=record["pilot_ms"], render_ms=record["render_wait_ms"],
                  budget_ms=args.budget_ms, stop_reason=record["stop_reason"], checks=record["budget_checks"],
                  stage_ms=record["stage_ms"], render=render, replay=replay, linear=exr, png=png,
                  files={p.name: p.stat().st_size for p in dest.iterdir() if p.is_file()})
    with (root / "audit.json").open("x", encoding="utf-8") as out:
        json.dump(report, out, indent=2, allow_nan=False)
    print("verified", args.size, w*h, replay, png)


if __name__ == "__main__":
    main()
