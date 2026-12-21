"""Windows：实窗启动至首张 PNG 回执计时。旧版和新版各用自己的解压目录与新输出目录。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import runpy
import subprocess
import time

from PIL import Image


def read_events(stream, log, start):
    # 在读到事件时记时，避免把主线程轮询间隔、进程退出和显卡清理混入写盘回执。
    events = {}
    for line in stream:
        elapsed = time.perf_counter() - start
        log.write(line)
        key = line.partition(b"=")[0]
        if key in (b"rt_build", b"photo", b"audit_encoded", b"photo_error"):
            events.setdefault(key.decode("ascii"), elapsed)
    return events


def measure(exe, scene, out, env, timeout):
    # 与无头工具共用 WDDM 按 PID 汇总的专用显存计数器。
    counter = runpy.run_path(str(Path(__file__).with_name("check-paged-result.py")))["Dedicated"]()
    peak = observations = 0
    try:
        with (out / "run.log").open("xb") as log, ThreadPoolExecutor(max_workers=1) as reader:
            start = time.perf_counter()
            with subprocess.Popen([exe, "--smoke-rt", scene], cwd=exe.parent, env=env,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as proc:
                records = reader.submit(read_events, proc.stdout, log, start)
                try:
                    while proc.poll() is None:
                        if time.perf_counter() - start > timeout:
                            raise TimeoutError(f"实窗出图超时：{out}")
                        peak = max(peak, counter.sample(proc.pid))
                        observations += 1
                        try:
                            proc.wait(timeout=0.1)
                        except subprocess.TimeoutExpired:
                            pass
                finally:
                    # 失败时只回收本次启动的测试进程。先让管道读完，再关闭流。
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait()
                    events = records.result()
    finally:
        counter.close()
    if proc.returncode or "photo_error" in events or not {"photo", "audit_encoded"} <= events.keys():
        raise RuntimeError(f"未成功写入成片，退出码 {proc.returncode}，详见 {out / 'run.log'}")
    if not peak:
        raise RuntimeError("没有采到进程专用显存")
    return dict(timing_s=events, peak_dedicated_gib=peak / 2**30, observations=observations)


def result_info(photo, camera, size, frames):
    # 计时测试只取文件头，画质与实际交换链读回交给 check-render-result.py。
    with Image.open(photo) as image:
        meta = json.loads(image.info["Rayweft"])
        stamp = meta["stamp"]
        if image.size != tuple(size) or not stamp["complete"] or stamp["step"] != frames:
            raise ValueError(f"保存结果与请求的画幅或帧数不同：{stamp}")
    plan = meta["plan"]
    eye, target, fov = camera
    x, y, z, w = plan["rotation"]
    back = [2*(x*z + y*w), 2*(y*z - x*w), 1 - 2*(x*x + y*y)]
    actual_target = [e - d * plan["orbit_distance"] for e, d in zip(plan["eye"], back)]
    observed = [*plan["eye"], *actual_target, plan["vertical_fov"]]
    expected = [*eye, *target, fov]
    if any(abs(a - b) > 1e-5 * max(1, abs(b)) for a, b in zip(observed, expected, strict=True)):
        raise ValueError("成片机位和指定机位不同，结果不可比较")
    return dict(app=meta["application"], stamp=stamp, paging=meta.get("paging"),
                exposure=meta["exposure"], bytes=photo.stat().st_size)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", type=Path)
    parser.add_argument("out", type=Path, help="新的测量目录")
    parser.add_argument("--exe", type=Path, required=True, help="解压后的桌面程序")
    parser.add_argument("--camera", required=True, type=json.loads, help="[眼点 xyz, 目标 xyz, 垂直视角]")
    parser.add_argument("--size", nargs=2, type=int, default=[3840, 2160])
    parser.add_argument("--frames", type=int, default=64)
    parser.add_argument("--seed", type=int, default=24301)
    parser.add_argument("--timeout", type=float, default=240, help="整个测试的超时秒数")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    scene = args.scene.resolve(strict=True)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    photo = out / "photo.png"
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAYWEFT_TEST_")}
    env.update(THREERT_SEED=str(args.seed), RAYWEFT_OPEN_NR="0",
               RAYWEFT_TEST_SIZE="%dx%d" % tuple(args.size), RAYWEFT_TEST_FRAMES=str(args.frames),
               RAYWEFT_TEST_CAMERA=json.dumps(args.camera), RAYWEFT_TEST_PHOTO=str(photo))
    report = measure(exe, scene, out, env, args.timeout)
    report.update(result_info(photo, args.camera, args.size, args.frames))
    report.update(scene=scene.name, camera=args.camera, seed=args.seed, size=args.size)
    (out / "desktop.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, ensure_ascii=False))


if __name__ == "__main__":
    main()
