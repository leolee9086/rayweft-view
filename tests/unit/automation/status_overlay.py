"""仅操作自己启动的 MCP 窗口。外置采集进程显存，不把探针装到渲染循环。"""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from selection_outline import fixture
from viewer_client import Viewer


def memory(pid):
    if sys.platform != "win32":
        return None
    cmd = ("$n=(Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory "
           f"-Filter \"Name LIKE 'pid_{pid}_%'\" | Where-Object Name -match '^pid_{pid}_' | "
           "Measure-Object DedicatedUsage -Sum).Sum; if ($n) { [int]($n/1MB) }")
    out = subprocess.check_output(["pwsh", "-NoProfile", "-Command", cmd], timeout=15).strip()
    return int(out) if out else None


def check(v):
    def settled():
        return v.wait(lambda s: s["rt"] and s["samples"] >= 128 and s["status_overlay"]["settled"], timeout=120)

    state = settled()
    doc = state["document"]
    status = state["status_overlay"]
    assert status["enabled"] and status["presented"] >= 128 and status["fps"] > 0, state
    base = v.capture()
    # 比观察窗长，允许首次初始化的 egui 多绘一帧，再取稳定读数。
    time.sleep(.35)
    first = v.call("viewer_snapshot")["status_overlay"]
    time.sleep(.8)
    last = v.call("viewer_snapshot")["status_overlay"]
    assert first == last, (first, last)
    print("idle", first, flush=True)
    rt = memory(v.p.pid)
    v.call("viewer_status_overlay", enabled=False)
    off = v.call("viewer_snapshot")["status_overlay"]
    assert not off["enabled"] and off["presented"] == 0 and off["fps"] is None, off
    assert base.tobytes() == v.capture().tobytes()
    v.call("viewer_status_overlay", enabled=True)
    v.wait(lambda s: s["status_overlay"]["presented"] > 0)
    v.call("viewer_render_mode", document=doc, rt=False)
    v.wait(lambda s: s["rt_parked"] and not s["rt"])
    assert base.size == v.capture().size
    time.sleep(1.2)  # Windows 专用显存计数器的采样周期
    raster = memory(v.p.pid)
    v.call("viewer_render_mode", document=doc, rt=True)
    after = settled()
    assert not after["rt_parked"] and after["document"] == doc, after
    img = v.capture()
    assert img.size == base.size and img.getbbox() is not None
    print("resumed", after["status_overlay"], "size", img.size,
          "dedicated_MiB(rt,raster,resumed)", (rt, raster, memory(v.p.pid)))


def multi(first, second):
    def settled(v):
        return v.wait(lambda s: s["rt"] and s["samples"] >= 128 and s["status_overlay"]["settled"], timeout=120)

    a, b = settled(first), settled(second)
    assert first.p.pid != second.p.pid and a["instance"] != b["instance"]
    first.call("viewer_status_overlay", enabled=False)
    for rt in [True, False, True]:
        if rt:
            if not first.call("viewer_snapshot")["rt"]:
                first.call("viewer_render_mode", document=a["document"], rt=True)
                settled(first)
        else:
            first.call("viewer_render_mode", document=a["document"], rt=False)
            first.wait(lambda s: s["rt_parked"] and not s["rt"])
        time.sleep(1.2)
        state = second.call("viewer_snapshot")
        assert state["document"] == b["document"] and state["samples"] >= 128
        assert state["rt"] and not state["rt_parked"] and state["status_overlay"]["enabled"]
        assert not first.call("viewer_snapshot")["status_overlay"]["enabled"]
        print("multi_rt", rt, "sizes", a["size"], b["size"], "dedicated_MiB",
              memory(first.p.pid), memory(second.p.pid), flush=True)



if __name__ == "__main__":
    args = argparse.ArgumentParser()
    args.add_argument("--exe", default="target/release/rayweft-view.exe")
    args.add_argument("--multi", action="store_true", help="两个独立进程交叉切换，不影响其它窗口")
    opts = args.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        fixture(root)
        with Viewer(str(root / "scene.gltf"), exe=opts.exe, timeout=310) as client:
            check(client)
            if opts.multi:
                with Viewer(str(root / "scene.gltf"), exe=opts.exe, timeout=310) as second:
                    multi(client, second)
