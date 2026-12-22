"""真实窗口与跨进程重开：同名共享网格双板，局部裁剪、过滤及历史。仅需 Pillow。"""
import argparse
import tempfile
from pathlib import Path

from PIL import ImageChops

from viewer_client import Viewer


def changed(a, b):
    assert a.size == b.size
    return ImageChops.difference(a, b).getbbox()


def assert_rejected(fn):
    try:
        fn()
    except ValueError as err:
        return str(err)
    raise AssertionError("应拒绝本次无效输入")


def inspect_scene(v):
    state = v.wait(lambda s: s["document"] is not None)
    doc = state["document"]

    def call(tool, /, **args):
        return v.call(tool, document=doc, **args)

    assert not call("viewer_render_mode", rt=False)["rt"]
    call("camera_view", eye=[0, 0, 4], target=[0, 0, 0], focal_mm=24)
    rows = v.call("transform_list")["nodes"]
    a, b = sorted((n for n in rows if n["kind"] == "mesh"), key=lambda n: n["world_position"][0])
    assert a["name"] == b["name"] == "同名墙板"
    assert a["world_position"][0] < 0 < b["world_position"][0]
    return call, a["entity"], b["entity"], [n for n in rows if n["kind"] == "clip"]


def check(v, paths):
    call, left, right, clips = inspect_scene(v)
    assert not clips
    a = v.capture()
    width, height = a.size

    def hit(x, y, select=False):
        # 正视机位片高 24 mm，深度 4 m；按实际物理画幅换算，而非写死窗口像素。
        pixel = [width / 2 + x * height / 4, height / 2 - y * height / 4]
        result = call("transform_pick", pixel=pixel, select=select)["hit"]
        return None if result is None else result["entity"]

    def undo(redo=False):
        return call("transform_history", redo=redo)

    assert hit(-1.15, .75) == left and hit(1.15, .75) == right
    ids = sorted([left, right])
    mask = dict(include=ids, exclude=[right])
    config = dict(lower=[-3, -2, -.5], upper=[3, 0, .5], filter=mask)
    op = call("clip_create", name="水平切墙", config=config)
    assert op["updated"] == 1 and not op["rebuilt"], op
    box = op["entity"]

    def get():
        return call("clip_get", entity=box)

    def edit(**kw):
        return call("clip_edit", entity=box, edit=kw)

    def move(y):
        return call("transform_translate", entity=box, position=[0, y, 0])

    assert call("entity_tree")["selected"] == box
    first = get()
    assert first["enabled"] and all(first[k] == value for k, value in config.items())
    b = v.capture()
    rect = changed(a, b)
    assert rect and rect[2] < width / 2 and abs(rect[3] - height / 2) <= 1, rect
    assert hit(-1.15, .75) is None and hit(-1.15, -.75) == left
    assert hit(1.15, .75, True) == right and get() == first
    assert changed(b, v.capture()) is None
    assert edit(**config)["updated"] == 0
    assert "正间距" in assert_rejected(lambda: edit(upper=[3, -2, .5]))
    assert "实例不可用" in assert_rejected(lambda: edit(filter=dict(include=[box])))
    assert get() == first
    undo()
    assert_rejected(get)
    assert changed(a, v.capture()) is None
    undo(True)
    assert get() == first and changed(b, v.capture()) is None
    print("创建、改选、无变化、失败回滚、撤销/重做", rect, flush=True)

    result = move(.5)
    c = v.capture()
    moved = changed(a, c)
    assert result["updated"] == 1 and not result["rebuilt"], (result, moved)
    assert moved[:3] == rect[:3] and abs(moved[3] - height * .375) <= 1, moved
    assert hit(-1.15, .25) == left and hit(-1.15, .75) is None
    assert undo()["updated"] == 1 and changed(b, v.capture()) is None
    assert undo(True)["updated"] == 1 and changed(c, v.capture()) is None
    edit(enabled=False)
    assert move(.25)["updated"] == 0 and changed(a, v.capture()) is None
    undo()
    undo()
    assert get() == first and changed(c, v.capture()) is None
    print("移动和历史回执", result, moved, flush=True)

    edit(filter=dict(include=[left]))
    call("entity_edit", edit=dict(action="delete", entity=left))
    assert get()["filter"] == dict(include=[], exclude=[])
    assert hit(1.15, .75) == right and hit(-1.15, -.75) is None
    undo()
    assert get()["filter"]["include"] == [left] and hit(-1.15, -.75) == left
    undo()
    assert get() == first and changed(c, v.capture()) is None
    edit(filter=dict(include=[]))
    assert changed(a, v.capture()) is None
    edit(filter={})
    assert get()["filter"]["include"] is None and hit(1.15, .75) is None
    undo()
    undo()
    assert get() == first
    print("删除最后目标、恢复、全部与空集", flush=True)

    # 两框求交：第二框只留左板上方区域；删除后恢复第一框。
    second = call("clip_create", name="第二框", config=dict(lower=[None, 0, None], filter=mask))["entity"]
    assert hit(-1.15, -.25) is None and hit(-1.15, .25) == left
    assert hit(-1.15, .75) is None and hit(1.15, -.25) == right
    call("entity_edit", edit=dict(action="delete", entity=second))
    assert changed(c, v.capture()) is None
    for path in paths:
        call("model_save", path=str(path))
    return c, config


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=Path("target/release/rayweft-view.exe"))
    parser.add_argument("--scene", type=Path, default=Path(__file__).resolve().parents[1] / "tests/fixtures/clip-twins.usda")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="裁剪验证-") as folder:
        paths = [Path(folder).resolve() / ("裁剪." + ext) for ext in ("usda", "usdc", "usd", "usdz")]
        with Viewer(args.scene.resolve(strict=True), exe=exe) as v:
            before, config = check(v, paths)
        for path in paths:
            with Viewer(path, exe=exe) as v:
                call, left, right, rows = inspect_scene(v)
                row, = rows
                assert row["name"] == "水平切墙" and row["world_position"] == [0, .5, 0], row
                restored = call("clip_get", entity=row["entity"])
                assert restored["enabled"] and restored["filter"] == dict(include=sorted([left, right]), exclude=[right])
                assert all(restored[k] == config[k] for k in ("lower", "upper"))
                assert changed(before, v.capture()) is None, path
                print(path.suffix, "新进程重开，位姿、六面、引用与像素一致", flush=True)


if __name__ == "__main__":
    main()
