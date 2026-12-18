"""真实窗口：中文层级、光追和光栅可见性、共同枢轴及追加后的同句柄恢复。"""
import argparse
import tempfile
from pathlib import Path

from check_mesh_instances import areas, fixture
from viewer_client import Viewer


def check(v, extra):
    d = v.wait(lambda s: s["rt"])["document"]
    v.call("camera_orbit", dx=.45 / .006, dy=-.25 / .006)

    def call(name, **args):
        return v.call(name, document=d, **args)

    def edit(action, **args):
        return call("entity_edit", edit=dict(action=action, **args))

    def rows():
        return {n["entity"]: n for n in v.call("transform_list")["nodes"]}

    def history(redo=False):
        return call("transform_history", redo=redo)

    initial = rows()
    left = min((e for e in initial if initial[e]["kind"] == "mesh"), key=lambda e: initial[e]["position"][0])
    root = edit("create", name="一楼")["entity"]
    group = edit("create", parent=root, name="灯具")["entity"]
    edit("rename", entity=group, name="书房 · 吊灯组")
    edit("reparent", entity=left, parent=group)
    result = call("entity_tree", search="书房", select=group, open=True)
    assert result["total"] == 1 and result["nodes"][0]["entity"] == group, result
    assert rows()[left]["world_position"] == initial[left]["world_position"]
    for constraint, raw, axis in [("rotate_z", [0, 0, 90], 1), ("scale_x", [2, 1, 1], 0)]:
        drag = call("transform_drag_begin", entities=[group, left], constraint=constraint, pivot=[0, 0, 0])
        status = call("transform_drag_preview", session=drag["session"], offset=raw)
        assert not status["rebuilt"], status
        new = rows()[left]["world_position"]
        expected = initial[left]["world_position"][0] * (1 if axis else 2)
        assert abs(new[axis] - expected) < 1e-5, new
        call("transform_drag_commit", session=drag["session"])
        history()
        assert rows()[left]["world_position"] == initial[left]["world_position"]
        print(constraint, new, status)

    def info():
        return call("modifier_list", entity=group)

    def modify(action, **args):
        return call("modifier_edit", entity=group, edit=dict(action=action, **args))

    def playback(action, **args):
        return call("modifier_playback", control=dict(action=action, **args))

    spec = next(s for s in info()["types"] if s["key"] == "oscillation")
    assert spec["label"] == "往返动画" and len(spec["parameters"]) == 4
    call("transform_translate", entity=group, position=[.25, 0, 0])
    manual = info()["transform"]
    assert manual["input"][12] == 0 and manual["output"][12] == .25, manual
    modify("reset")
    assert info()["transform"] is None
    history()
    assert info()["transform"] == manual
    history()
    assert info()["transform"] is None
    layer = dict(kind=spec["key"], enabled=True, values=[-9, 0, 0, 4])
    modify("set", layer=layer)
    playback("play")
    v.wait(lambda _: info()["playback"]["seconds"] > 0, timeout=10)
    paused = playback("pause")["playback"]
    assert not paused["playing"] and info()["playback"] == paused, paused
    for rt in [True, False]:
        call("viewer_render_mode", rt=rt)
        frame = v.frame if rt else v.capture
        moved = playback("seek", seconds=1)
        assert not moved["rebuilt"] and rows()[group]["position"] == [0, 0, 0], moved
        assert abs(rows()[left]["world_position"][0] - initial[left]["world_position"][0] + 9) < 1e-5
        assert playback("seek", seconds=1)["updated"] == 0
        hidden = areas(frame())
        observed = rows()
        camera = next(row for row in observed.values() if row["kind"] == "camera")
        print("captured", rt, observed[left]["world_position"], camera["world_position"], info()["playback"])
        assert info()["playback"] == moved["playback"]
        assert abs(observed[left]["world_position"][0] - initial[left]["world_position"][0] + 9) < 1e-5
        playback("stop")
        restored = areas(frame())
        print("animation", rt, hidden.tolist(), restored.tolist(), moved)
        assert hidden[:, 0].max() < 100 and hidden[:, 1].min() > 1000
        assert restored.min() > 1000 and rows()[left]["world_position"] == initial[left]["world_position"]
    # 播放和定位只改变采样时钟，撤销一次便回到挂载之前。
    history()
    assert info()["layers"] == []
    history(True)
    assert info()["layers"] == [layer]
    playback("seek", seconds=1)
    call("transform_translate", entity=group, position=[.5, 0, 0])
    assert not info()["playback"]["active"] and info()["transform"]["output"][12] == .5
    history()
    modify("remove", kind=layer["kind"])
    assert info()["layers"] == []
    # 相机播放时改变的是观察位置；整段定位和停止不应被导航器写回历史。
    camera = next(e for e, row in initial.items() if row["kind"] == "camera")
    eye = rows()[camera]
    call("modifier_edit", entity=camera, edit=dict(action="set", layer=layer))
    call("viewer_render_mode", rt=True)
    moved = playback("seek", seconds=1)
    assert moved["updated"] == 1 and not moved["rebuilt"], moved
    offscreen = areas(v.frame())
    sampled = rows()[camera]
    assert sampled["local_matrix"] == eye["local_matrix"]
    assert abs(sampled["world_position"][0] - eye["world_position"][0] + 9) < 1e-5
    assert offscreen.max() < 100, offscreen
    playback("stop")
    facing = areas(v.frame())
    assert rows()[camera]["world_position"] == eye["world_position"] and facing.min() > 1000
    history()
    assert not call("modifier_list", entity=camera)["layers"]
    print("camera_animation", offscreen.tolist(), facing.tolist(), moved)


    for rt in [True, False]:
        call("viewer_render_mode", rt=rt)
        frame = v.frame if rt else v.capture
        before = areas(frame())
        deleted = edit("delete", entity=root)
        assert not {left, root, group}.intersection(rows())
        hidden = areas(frame())
        history()
        restored = areas(frame())
        print("branch", rt, before.tolist(), hidden.tolist(), restored.tolist(), deleted)
        assert before[:, 0].min() > 1000 and hidden[:, 0].max() < 100 and restored[:, 0].min() > 1000
        assert hidden[:, 1].min() > 1000 and rows()[left]["parent"] == group
    call("viewer_render_mode", rt=True)
    history(True)
    ticket = v.call("model_import", action="drop", path=str(extra))["prompt"]["ticket"]
    v.call("model_import", action="choose", ticket=ticket, choice="append")
    v.wait(lambda s: s["rt"] and not s["loading"] and s["imports"]["files"] == 2)
    moved = [e for e, row in rows().items() if e not in initial and row["kind"] == "mesh" and row["position"][0] < 0]
    assert moved
    for e in moved:
        call("transform_translate", entity=e, position=[-9, 0, 0])
    assert areas(v.frame())[:, 0].max() < 100
    for _ in moved:
        history()
    history()
    assert rows()[left]["parent"] == group
    change = call("transform_translate", entity=left, position=[-2, 0, 0])
    assert change["updated"] == 1 and not change["rebuilt"], change
    print("tree_append_ok", group, left)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir="target") as root:
        a = fixture(Path(root).resolve())
        b = fixture(Path(root).resolve(), True)
        with Viewer(a, timeout=180, exe=args.exe) as viewer:
            check(viewer, b)
