"""从仓库根目录运行：python tools/check_native_panels.py 场景.gltf（中心需有可选几何）。"""
import argparse
import math
import time

from viewer_client import Viewer


def check(viewer):
    def panels(**args):
        return {p["key"]: p for p in viewer.call("viewer_panels", **args)}

    def wait_panels(test):
        deadline = time.monotonic() + 10
        while True:
            windows = panels()
            if windows.keys() == keys and test(windows):
                return windows
            if time.monotonic() >= deadline:
                raise TimeoutError(windows)
            time.sleep(0.1)

    def drawn(windows):
        return all(p["open"] and p["frames"] for p in windows.values())

    def idle(label):
        # 采样时摄影窗跟随成片更新。只在当前机位已收敛后测量，不靠等待固定时长猜测。
        state = viewer.wait(lambda s: s["rt"] and s["status_overlay"]["settled"])
        before = panels()
        assert drawn(before), before
        # 两个独立观察段；不能通过反复挪动起点来掩盖多余重绘。
        for _ in range(2):
            time.sleep(0.7)
            after = panels()
            assert after.keys() == keys and drawn(after), after
            diff = {k: after[k]["frames"] - before[k]["frames"] for k in sorted(keys)}
            print(label, state["samples"], diff, flush=True)
            assert not any(diff.values()), diff
            before = after
        return before

    state = viewer.wait(lambda s: s["rt"])
    doc = state["document"]
    keys = set(panels())
    assert keys == {"browser", "environment", "material", "photo", "plugins",
                    "properties", "shortcuts", "tools", "tree"}, keys
    for key in sorted(keys):
        panels(key=key, open=True)
    wait_panels(drawn)
    before = idle("idle")

    # 正对照：窗口不能靠停止处理事件通过空闲检查。选与当前值不同的焦距，保持画面中心。
    original = viewer.call("camera_view", document=doc)["focal_mm"]
    focal = 36 if original < 30 else 24
    update = viewer.call("camera_view", document=doc, focal_mm=focal)
    assert math.isclose(update["focal_mm"], focal, rel_tol=1e-5), update
    changed = ("photo", "properties")
    result = wait_panels(lambda w: all(w[k]["frames"] > before[k]["frames"] for k in changed))
    print("lens", original, focal, {k: result[k]["frames"] - before[k]["frames"] for k in changed})
    idle("idle_after_lens")

    panels(key="properties", open=False)
    wait_panels(lambda w: all(w[k]["open"] == (k != "properties") for k in keys))
    x, y = state["size"]
    viewer.call("transform_pick", document=doc, pixel=[x / 2, y / 2], select=True)
    wait_panels(drawn)
    for key in sorted(keys):
        panels(key=key, open=False)
    wait_panels(lambda w: not any(p["open"] for p in w.values()))
    print("close_reopen_ok")


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("model")
    args.add_argument("--exe", default="target/release/rayweft-view.exe")
    options = args.parse_args()
    with Viewer(options.model, exe=options.exe, timeout=180) as viewer:
        check(viewer)
