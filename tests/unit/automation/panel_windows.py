"""以窗口 MCP 检查原生工具窗。仅操作此脚本新建的进程和临时场景。"""
import argparse
import os
from pathlib import Path
import tempfile
import time

from selection_center import fixture
from viewer_client import Viewer


PANELS = ("tree", "properties", "material", "photo", "tools", "browser",
          "plugins", "environment", "shortcuts")


def check(v, root):
    doc = v.wait(lambda s: s["document"] is not None and s["rt"] and not s["loading"],
                 timeout=120)["document"]

    def call(name, **args):
        return v.call(name, document=doc, **args)

    def panels():
        return {p["key"]: p for p in v.call("viewer_panels")}

    def toggle(key, visible, after=0):
        # requested 只表示登记成功；等到渲染线程确实交帧，或原生窗口确实关闭。
        v.call("viewer_panels", key=key, open=visible)
        until = time.monotonic() + 15
        while True:
            p = panels()[key]
            if p["requested"] == p["open"] == visible and (not visible or p["frames"] > after):
                return p["frames"]
            if time.monotonic() >= until:
                raise TimeoutError((key, visible, after, p))
            time.sleep(.05)

    def camera():
        page = v.call("transform_list")
        assert page["document"] == doc, page
        cam, = [n for n in page["nodes"] if n["kind"] == "camera"]
        return cam

    assert set(PANELS) <= panels().keys(), panels()
    frames = {"tree": toggle("tree", True)}
    cam = camera()["entity"]
    call("entity_edit", edit=dict(action="rename", entity=cam, name="入口人视"))
    call("entity_edit", edit=dict(action="create", name="活动相机"))
    lamp = call("ies_add", position=[0, 0, .5], path=str((root / "spot.ies").resolve()))
    assert lamp["bound"] and not lamp["warning"], lamp
    # 选中对象与驱动视口的实体必须可区分。只读窗口帧数，不能把选择结果当作已重绘。
    before = panels()["tree"]["frames"]
    for entity in (cam, lamp["entity"]):
        selected = call("entity_tree", select=entity)
        assert selected["selected"] == entity, selected
    frames["tree"] = toggle("tree", True, after=before)
    active = camera()
    assert active["entity"] == cam and active["name"] == "入口人视", active
    assert call("entity_tree")["selected"] == lamp["entity"]
    for key in PANELS[1:]:
        frames[key] = toggle(key, True)
        toggle(key, False)
    toggle("tree", False)
    # 重新打开一次，覆盖材质纹理/窗口上下文销毁重建。
    for key in ("material", "tree"):
        toggle(key, True)
        toggle(key, False)
    assert not any(p["open"] or p["requested"] for k, p in panels().items() if k in PANELS)
    assert call("entity_tree")["selected"] == lamp["entity"]
    print("panels_ok", frames, "camera", cam, "selected_lamp", lamp["entity"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        os.environ["RAYWEFT_CONFIG_DIR"] = tmp
        fixture(root)
        with Viewer(str(root / "scene.gltf"), timeout=180, exe=args.exe,
                    startup=("--light-rig", str(root / "rig.json"), str(root))) as viewer:
            check(viewer, root)
