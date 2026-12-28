"""真实窗口：共享实例、选择范围、原点、分支导出和跨进程偏好。"""
import argparse
import base64
import io
import json
import os
import tempfile
from pathlib import Path

from PIL import Image

from viewer_client import Viewer


def check(viewer, folder):
    doc = viewer.wait(lambda s: s["document"] is not None and not s["loading"])["document"]

    def call(tool, **args):
        return viewer.call(tool, document=doc, **args)

    def scope(action=None):
        return call("selection_scope", action=action)

    def edit(action, **args):
        return call("entity_edit", edit=dict(action=action, **args))

    def pick(pixel, **args):
        return scope(dict(pick=dict(pixel=pixel, **args)))

    def ui_frame():
        data = viewer.tool("viewer_screenshot", ui=True)["data"]
        return Image.open(io.BytesIO(base64.b64decode(data))).convert("RGB")

    def samples(image):
        return [image.getpixel(tuple(map(round, point))) for point in (a, b, (width/2, height/2))]

    assert scope()["mode"] == "direct"
    call("viewer_render_mode", rt=False)
    call("camera_view", eye=[0, 0, 4], target=[0, 0, 0], focal_mm=24)
    viewer.wait(lambda s: s["panel"] is not None)
    width, height = viewer.capture().size
    a, b = ([width/2 + x*height/4, height/2] for x in (-1.15, 1.15))
    left, right = (call("transform_pick", pixel=p)["hit"]["entity"] for p in (a, b))
    assert left != right and pick(a)["selected"] == left
    outer = edit("create", name="外组")["entity"]
    inner = edit("create", name="内组", parent=outer)["entity"]
    edit("reparent", entity=left, parent=inner)
    edit("reparent", entity=right, parent=outer)
    scope("clear")
    assert scope({"mode": "hierarchical"})["path"] == []
    assert json.loads((folder / "selection-ui.json").read_text(encoding="utf-8"))["mode"] == "hierarchical"
    baseline = viewer.capture()
    clear = samples(ui_frame())
    assert pick(a)["selected"] == outer
    assert call("transform_pick", pixel=a)["hit"]["entity"] == left
    entered = pick(a, double=True)
    assert entered["path"] == [outer] and not entered["members"], entered
    assert pick(a)["selected"] == inner
    pair = pick(b, toggle=True)
    assert set(pair["members"]) == {inner, right}, pair
    assert pick(b, toggle=True)["members"] == [inner]
    assert pick(a, double=True)["path"] == [outer, inner]
    # 左板在范围内；右板是同一网格的外部实例。中点是两板之间的背景。
    current = samples(ui_frame())
    assert current[0] == clear[0] and current[1] != clear[1] and current[2] == clear[2], (clear, current)
    assert baseline.tobytes() == viewer.capture().tobytes(), "范围标识不能写进纯图"
    # 只改显示偏好，不能重新选择、退出范围或推进文档的选择代次。
    before = scope()
    for fade, expected in ((False, clear), (True, current)):
        changed = scope({"setting": {"fade": fade}})
        assert changed["settings_error"] is None and changed["options"]["fade"] is fade, changed
        assert all(changed[k] == before[k] for k in ("mode", "path", "selected", "members", "revision")), changed
        assert samples(ui_frame()) == expected, (fade, expected)
    assert pick(a, double=True)["selected"] == left
    assert not pick(b)["members"]  # 组外不会误选另一块同名板
    assert pick(b, double=True)["selected"] == inner
    assert scope({"leave": {}})["selected"] == outer
    assert not scope()["path"]
    svg = folder / "选组.svg"
    report = call("viewer_export_selection_svg", path=str(svg))
    assert report["views"] == 7 and report["segments"] > 0 and svg.stat().st_size, report
    custom = {"mode": "custom", "point": [0, 0.8, 0]}
    selection = call("selection_origin", origin=custom)
    assert selection["entities"] == [outer] and selection["origin"]["mode"] == "custom", selection
    assert abs(selection["point"][1] - 0.8) < 1e-6 and call("selection_origin") == selection, selection
    output = folder / "选组.usda"
    call("model_save", entities=selection["entities"], origin=selection["origin"], path=str(output))
    assert output.stat().st_size
    call("entity_tree", select=left)
    assert scope()["path"] == [outer, inner]
    assert call("selection_origin")["origin"]["mode"] == "world"
    edit("reparent", entity=inner, parent=None)
    assert scope()["path"] == [inner]
    call("transform_history", redo=False)
    assert scope()["path"] == [outer, inner]
    edit("delete", entity=inner)
    assert scope()["path"] == [outer]
    call("transform_history", redo=False)
    call("entity_tree", select=left)
    assert scope({"leave": {"depth": 0}})["selected"] == outer
    scope({"mode": "direct"})
    assert json.loads((folder / "selection-ui.json").read_text(encoding="utf-8"))["mode"] == "direct"
    assert pick(b)["selected"] == right
    scope({"mode": "hierarchical"})
    saved = scope({"setting": {"outside_exit": False}})
    assert saved["settings_error"] is None and not saved["options"]["outside_exit"], saved
    print("选择、范围淡化、共享实例、树与历史、SVG、原点和另存通过", report)


def check_reopened(viewer):
    # 只等文档就绪；不能让创建面板成为查询、切换模式或读取偏好的前置条件。
    doc = viewer.wait(lambda s: s["document"] is not None and not s["loading"])["document"]

    def scope(action=None):
        return viewer.call("selection_scope", document=doc, action=action)

    first = scope()
    assert first["mode"] == "hierarchical" and first["path"] == [] and first["members"] == [], first
    assert first["selected"] is None and first["options"]["outside_exit"] is False, first
    assert first["settings_error"] is None, first
    direct = scope({"mode": "direct"})
    assert direct["mode"] == "direct" and direct["options"] == first["options"], direct
    restored = scope({"mode": "hierarchical"})
    assert restored["mode"] == "hierarchical" and restored["options"] == first["options"], restored
    viewer.wait(lambda s: s["panel"] is not None)
    viewer.capture()
    after = scope()
    assert after == restored, (restored, after)
    print("重开只继承偏好，文档先于面板可用，呈现不反写选区")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=Path("target/release/rayweft-view.exe"))
    args = parser.parse_args()
    scene = Path(__file__).resolve().parents[1] / "tests/fixtures/clip-twins.usda"
    with tempfile.TemporaryDirectory(prefix="scope-") as directory:
        folder = Path(directory).resolve()
        os.environ["RAYWEFT_SETTINGS_DIR"] = str(folder)
        exe = args.exe.resolve(strict=True)
        with Viewer(scene, exe=exe) as viewer:
            check(viewer, folder)
        with Viewer(scene, exe=exe) as reopened:
            check_reopened(reopened)


if __name__ == "__main__":
    main()
