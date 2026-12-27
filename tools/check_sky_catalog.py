"""离线天球验收：启动真正的无窗 MCP，比较目录应用与启动时固定全景的 GPU 成片。

依赖 numpy、OpenEXR 3、Pillow。第三个参数必须是新目录；测试缓存与日常目录隔离。
"""
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image

from viewer_client import Viewer


def fixture(root):
    cache = root / "cache"
    directory = cache / "Rayweft" / "PolyHaven"
    directory.mkdir(parents=True)
    os.environ["RAYWEFT_CACHE"] = str(cache)
    catalog = {f"sky{i}": {"name": f"Light {i}", "tags": ["Studio" if i % 2 == 0 else "Sunset"]}
               for i in range(9)}
    (directory / "catalog.json").write_text(json.dumps(catalog), encoding="utf8")
    # 4×2 的平坦 RGBE；红、蓝两球在每个方向都有不同的辐亮度。
    header = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 4\n"
    for name, red, blue in [("sky8-1k", 192, 16), ("sky5-2k", 16, 192)]:
        (directory / (name + ".hdr")).write_bytes(header + bytes([red, 32, blue, 129]) * 8)
    return directory


def wait_for(client, done, **params):
    until = time.monotonic() + 15
    while True:
        state = client.call("sky_status", **params)
        if done(state):
            return state
        if state["catalog"] == "failed" or time.monotonic() >= until:
            raise AssertionError(state)
        time.sleep(0.025)


def reject(client, tool, **params):
    try:
        client.call(tool, **params)
    except ValueError:
        return
    raise AssertionError((tool, params))


def apply(client, sky, res):
    pending = client.call("sky_apply", id=sky, resolution=res)["receipt"]
    assert pending["state"] == "pending", pending
    number = pending["request"]
    state = wait_for(client, lambda s: s["receipt"]["state"] != "pending", request=number)
    assert state["current"] == number and state["receipt"]["state"] == "configured", state
    assert state["receipt"]["name"] == f"{sky}-{res.lower()}.hdr"
    return number


def pixels(path):
    data = OpenEXR.File(str(path / "linear.exr")).channels()["RGB"].pixels
    with Image.open(path / "display.png") as img:
        png = np.array(img.convert("RGB"))
    assert data.shape == png.shape == (144, 256, 3) and np.isfinite(data).all()
    return data, png


def check(exe, model, root, online):
    # 默认模式验证真实照明和背景；固定参考另关在线辐亮度缓存，保留严格逐像素断言。
    if online:
        os.environ.pop("THREERT_CACHE", None)
    else:
        os.environ["THREERT_CACHE"] = "0"
    os.environ["THREERT_SEED"] = "24301"
    root.mkdir(parents=True, exist_ok=False)
    directory = fixture(root)
    options = dict(width=256, height=144, frames=4)
    with Viewer("--headless", model, root, exe=exe, timeout=180) as client:
        tools = {t["name"] for t in client.rpc("tools/list")["tools"]}
        assert {"sky_catalog", "sky_status", "sky_apply"} <= tools
        initial = client.call("sky_status")
        assert initial["catalog"] == "idle" and initial["current"] is None
        reject(client, "sky_apply", id="sky8", resolution="1k")
        before = client.call("model_inspect")
        state = client.call("sky_catalog", query="  STUDIO ")
        assert state["catalog"] == "loading", state
        state = wait_for(client, lambda s: s["catalog"] == "ready")
        assert state["total"] == 5 and state["pages"] == 2 and len(state["items"]) == 4, state
        second = client.call("sky_catalog", page=2)
        assert [i["id"] for i in second["items"]] == ["sky8"]
        reject(client, "sky_catalog", page=0)
        reject(client, "sky_catalog", query="Sunset", page=2)
        reject(client, "sky_catalog", page=2**63)
        reject(client, "sky_status", request=43210)
        reject(client, "sky_apply", id="../sky8", resolution="1k")
        reject(client, "sky_apply", id="sky8", resolution="16k")
        reject(client, "sky_apply", id="sky8", resolution="1k", path=str(model))
        assert client.call("sky_status") == second
        red = apply(client, "sky8", "1K")
        reject(client, "render_frame", name="conflict", uniform_sky=0, **options)
        assert not (root / "conflict").exists()
        no_match = client.call("sky_catalog", query="nothing-here")
        assert no_match["page"] == 1 and not no_match["items"] and no_match["current"] == red
        for name, request in [("red", red), ("blue", None)]:
            if request is None:
                page = client.call("sky_catalog", query="sunset")
                assert page["total"] == 4 and page["page"] == 1
                request = apply(client, "sky5", "2k")
                old = client.call("sky_status", request=red)
                assert old["receipt"]["request"] == red and old["current"] == request != red
            t = client.call("render_frame", name=name, **options)
            assert t["transport"]["radiance_cache"] == ("online" if online else "off"), t
            print(t["transport"]["radiance_cache"], name, "sky_request", request, "frames", t["frames"], flush=True)
            assert t["sky_request"] == request and t["light_rig"]["sky"] == "panorama", t
        after = client.call("model_inspect")
        environment = after.pop("environment")
        assert environment == client.call("environment_get")["environment"]
        assert environment["map"] == {"name": "sky5-2k.hdr", "width": 4, "height": 2}
        assert after == {k: v for k, v in before.items() if k != "environment"}
    if not online:
        # 独立进程直接指定同一文件，逐个通道核实，无需从 UI 或回执推断最终成片。
        for name, hdr in [("red", "sky8-1k"), ("blue", "sky5-2k")]:
            path = directory / (hdr + ".hdr")
            subprocess.run([exe, "--panorama", path, "--render", model, root, name + "_ref",
                            "--width", "256", "--height", "144", "--frames", "4"],
                           check=True, timeout=180, stdout=subprocess.PIPE)
            for actual, reference in zip(pixels(root / name), pixels(root / (name + "_ref"))):
                np.testing.assert_array_equal(actual, reference)
    red, red_png = pixels(root / "red")
    blue, blue_png = pixels(root / "blue")
    changed = int(np.any(red != blue, axis=2).sum())
    assert changed and np.any(red_png != blue_png)
    for name, rgb in [("red", [1.5, 0.25, 0.125]), ("blue", [0.125, 0.25, 1.5])]:
        image, _ = pixels(root / name)
        # 恒定 RGBE 的已知背景像素。另检查模型区域，避免只换了背景。
        np.testing.assert_array_equal(image[0, 0], rgb)
    surface = np.any(red != red[0, 0], axis=2) & np.any(blue != blue[0, 0], axis=2)
    assert surface.any()
    assert red[surface, 0].mean() > blue[surface, 0].mean()
    assert blue[surface, 2].mean() > red[surface, 2].mean()
    print("catalog: 9; negative cases: 9; changed pixels:", changed, "surface:", int(surface.sum()))
    if not online:
        print("EXR and PNG equal fixed panorama, all channels")


if __name__ == "__main__":
    binary, scene, output = (Path(p).resolve() for p in sys.argv[1:])
    output.mkdir(parents=True, exist_ok=False)
    check(binary, scene, output / "online", True)
    check(binary, scene, output / "fixed", False)
