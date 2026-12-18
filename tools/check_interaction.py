"""真实窗口回归。仅通过项目 MCP 和像素读回验证，不接管桌面输入。"""
import argparse
import base64
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from check_mesh_instances import areas, fixture
from viewer_client import Viewer


def rejected(command, **kwargs):
    try:
        command(**kwargs)
    except ValueError:
        return
    raise AssertionError(f"意外接受：{kwargs}")


def check(v, output):
    s = v.wait(lambda state: state["rt"])
    d = s["document"]
    w, h = s["size"]

    def screen(name):
        if output:
            output.mkdir(parents=True, exist_ok=True)
            (output / f"{name}.png").write_bytes(base64.b64decode(v.tool("viewer_screenshot", ui=True)["data"]))

    rows = v.call("viewer_shortcuts")
    by_name = {r["name"]: r for r in rows}
    assert len(rows) == len(by_name)
    for a, b in [("material_bucket", "camera_boost"), ("material_pointer", "material_paint"),
                 ("camera_near", "camera_faster"), ("camera_pan", "camera_look")]:
        assert by_name[a]["scope"] != by_name[b]["scope"]
        assert by_name[a]["keys"] == by_name[b]["keys"] and by_name[a]["editable"]
    assert by_name["material_bucket"]["keys"] == "Shift"
    assert by_name["model_save_dialog"]["keys"] == "Ctrl+Shift+S"
    assert not by_name["ui_activate"]["editable"] and "鼠标" in by_name["ui_activate"]["keys"]
    print("routes", len(rows), "readonly", sum(not r["editable"] for r in rows))

    def nav(**kw):
        return v.call("camera_navigation", **kw)

    start = nav()
    assert start["mode"] == "orbit"
    for mode, speed in [("fly", 3.5), ("walk", 1.5), ("orbit", 2)]:
        status = nav(mode=mode, speed=speed)
        assert status == dict(mode=mode, speed=speed, eye=start["eye"]), status
    rejected(nav, mode="fly", speed=0)
    assert nav() == start
    print("navigation", start)
    v.call("camera_orbit", dx=.45 / .006, dy=-.25 / .006)

    def recipes():
        return [m["settings"] for m in v.call("material_list")["items"]]

    def pointer(x, y, sample=False, paint=False):
        return v.call("material_pointer", x=x, y=y, sample=sample, paint=paint)

    before = recipes()
    assert len(before) == 2 and before[0] != before[1], before
    image = v.frame()
    colors = areas(image)
    assert colors[:, 0].min() > h ** 2 * .01 and colors[:, 1].max() < 100, colors
    r, g, b = np.array(image, dtype=np.float32).transpose(2, 0, 1)[:3]

    def center(mask):
        y, x = np.nonzero(mask)
        assert x.size > 500
        return int(np.median(x)), int(np.median(y))

    source = center((r > 70) & (r > 1.6 * np.maximum(g, b)))
    blue = (b > 70) & (b > 1.6 * np.maximum(r, g))
    blue[:, :w // 2] = False
    blue[h // 2:] = False
    target = center(blue)
    v.call("material_panel", open=True, picking=True)
    v.wait(lambda _: any(p["key"] == "material" and p["frames"] for p in v.call("viewer_panels")))
    pointer(*source)
    screen("吸管")
    picked = pointer(*source, sample=True)
    assert picked["target"] == picked["selected"] == 0 and picked["picking"], picked
    missed = pointer(w // 2, h // 2, paint=True)
    assert missed["picking"] and missed["target"] is None and recipes() == before, missed
    rejected(pointer, x=target[0], y=target[1], paint=True, sample=True)
    applied = pointer(*target, paint=True)
    assert applied == dict(target=1, selected=0, picking=True), applied
    assert recipes() == [before[0], before[0]]
    v.call("material_panel", open=False, picking=False)

    def painted():
        frame = v.frame()
        # 只点击右上角一次；右下角实例共享槽，必须一起得到两个贴图色条。
        for half in [frame.crop((0, 0, w, h // 2)), frame.crop((0, h // 2, w, h))]:
            assert areas(half)[:, 1].min() > h ** 2 * .004, areas(half)
        result = areas(frame)
        np.testing.assert_allclose(result[:, 0], colors[:, 0], rtol=.04)
        return result

    changed = painted()
    v.call("material_history", document=d, redo=False)
    assert recipes() == before
    restored = areas(v.frame())
    assert restored[:, 1].max() < 100, restored
    v.call("material_history", document=d, redo=True)
    assert recipes() == [before[0], before[0]]
    repeated = painted()
    print("paint_shared", source, target, [c.tolist() for c in [colors, changed, restored, repeated]])
    screen("共享材质槽")

    profile = str(Path("target/ies-profiles/Overhead.ies").resolve())
    lamp = v.call("ies_add", document=d, path=profile, position=[0, .32, 0])["entity"]
    v.call("entity_tree", document=d, select=lamp)
    v.wait(lambda _: any(p["key"] == "properties" and p["frames"] for p in v.call("viewer_panels")))
    v.frame()
    screen("配光网")
    state = v.call("light_get", document=d, entity=lamp)
    assert state["profile_curves"] > 2 and state["peak_cd"] > 0
    print("profile", state["profile_curves"], state["peak_cd"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    parser.add_argument("--screens", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory() as root:
        os.environ["RAYWEFT_CONFIG_DIR"] = root
        model = fixture(Path(root), separate=True)
        with Viewer(model, exe=args.exe, timeout=180) as viewer:
            check(viewer, args.screens)

        # 进程重启只在隔离目录内改写配置，验证个人绑定与另一模式的默认键互不影响。
        settings = {"material_bucket": [{"key": {"Mouse": "Back"}, "mods": 0}]}
        (Path(root) / "shortcuts.json").write_text(json.dumps(settings), encoding="utf-8")
        with Viewer(model, exe=args.exe, timeout=180) as viewer:
            viewer.wait(lambda state: state["document"] is not None)
            rows = {r["name"]: r for r in viewer.call("viewer_shortcuts")}
            assert rows["material_bucket"]["keys"] == "鼠标后退键"
            assert rows["material_bucket"]["default"] == rows["camera_boost"]["keys"] == "Shift"
            print("restart_binding_ok")
