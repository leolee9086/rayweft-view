"""窗口实测。连续追加 PNG、DDS 实例，保护编辑历史与 IES，验证打开、取消和失败。"""
import argparse
from pathlib import Path
import tempfile

from check_mesh_instances import areas, fixture
from viewer_client import Viewer


def check(v, original, second):
    d = v.wait(lambda s: s["rt"])["document"]
    def nodes():
        return {n["entity"]: n for n in v.call("transform_list")["nodes"]}

    def send(path, action="drop"):
        return v.call("model_import", action=action, path=str(path))

    def choose(ticket, choice):
        return v.call("model_import", action="choose", ticket=ticket, choice=choice)

    def ready(count):
        return v.wait(lambda s: s["rt"] and not s["loading"] and not s["imports"]["queued"]
                      and not s["imports"]["textures_pending"] and s["imports"]["files"] == count)

    def move(entity, position):
        return v.call("transform_translate", document=d, entity=entity, position=position)

    def emission():
        return [m["settings"]["intensity"] for m in v.call("material_list")["items"]]

    v.call("camera_orbit", dx=.45 / .006, dy=-.25 / .006)
    initial = nodes()
    left = min((e for e in initial if initial[e]["kind"] == "mesh"), key=lambda e: initial[e]["position"][0])
    camera = next(e for e in initial if initial[e]["kind"] == "camera")
    profile = str(Path("target/ies-profiles/Overhead.ies").resolve())
    ies = v.call("ies_add", document=d, path=profile, position=[100, 3, 0])["entity"]

    def lamp():
        return v.call("light_get", document=d, entity=ies)["values"]

    initial_lamp = lamp()
    edit = v.call("light_edit", document=d, entity=ies, edit=dict(action="set", intensity=3, kelvin=3200))
    assert edit["updated"] == 1 and not edit["rebuilt"], edit
    changed = lamp()
    assert changed["kelvin"] == 3200 and changed["intensity"] == 3, changed
    v.call("material_emission", document=d, index=0, color=[1, 1, 1], intensity=3)
    move(left, [-10, 0, 0])
    v.call("entity_tree", document=d, select=left)
    before = nodes()
    assert emission() == [3], emission()
    print("before", d, areas(v.frame()).tolist(), before[left])
    first = send(second)["prompt"]["ticket"]
    assert send(second)["queued"] == 2
    second_ticket = choose(first, "cancel")["prompt"]["ticket"]
    assert second_ticket != first
    try:
        choose(first, "open")
        raise AssertionError("过期选择命中了下一个文件")
    except ValueError:
        pass
    send(original.with_name("missing.glb"))
    send(original)
    choose(second_ticket, "append")
    state = ready(3)
    print("after", state["imports"], emission())
    assert state["document"] == d and state["imports"]["failure"]
    assert state["imports"]["remembered"] and state["imports"]["triangles"] == 12
    assert emission() == [3, 1, 1]
    after = nodes()
    assert len(after) == len(before) + 4
    assert all(after[e] == before[e] for e in (camera, left, ies))
    assert lamp() == changed, lamp()
    assert v.call("entity_tree", document=d)["selected"] == left
    # 追加改变了渲染对象表；跨过新增灯具这一步，再用同一句柄重做。
    # 每步只动一个实体：先撤销移动、调光、插灯，再按相反顺序重做。
    for redo, expected, moved in ((False, changed, False), (False, initial_lamp, False), (False, None, False),
                                  (True, initial_lamp, False), (True, changed, False), (True, changed, True)):
        status = v.call("transform_history", document=d, redo=redo)
        assert status["updated"] == 1 and not status["rebuilt"], status
        page = nodes()
        assert page[left] == (before if moved else initial)[left]
        assert (ies in page) == (expected is not None)
        if expected is not None:
            assert page[ies] == before[ies] and lamp() == expected
    print("lamp_after_append", ies, changed["intensity"], changed["kelvin"])
    assert v.call("entity_tree", document=d)["selected"] == left and emission() == [3, 1, 1]
    change = move(ies, [120, 3, 0])
    assert change["updated"] == 1 and not change["rebuilt"], change
    newcomers = [e for e in after if e not in before and after[e]["position"][0] < 0]
    for rt in (True, False):
        v.call("viewer_render_mode", document=d, rt=rt)
        capture = v.frame if rt else v.capture
        present = areas(capture())
        for e in newcomers:
            move(e, [-9, 0, 0])
        hidden = areas(capture())
        print("rt", rt, "added", present.tolist(), "hidden", hidden.tolist())
        # 右侧由强度改过的原材质和共面实例覆盖，以同状态的前后差值验证不变性。
        assert present[:, 0].min() > 1000 and hidden[:, 0].max() < 100, hidden
        assert abs(present[:, 1] - hidden[:, 1]).max() < 150, hidden
        for e in newcomers:
            move(e, after[e]["position"])
    v.call("viewer_render_mode", document=d, rt=True)
    send(second, "open")
    fresh = ready(1)
    assert fresh["document"] != d and not fresh["imports"]["remembered"]
    assert len(nodes()) == len(initial) and emission() == [1]
    ticket = send(original)["prompt"]["ticket"]
    choose(ticket, "open")
    assert ready(1)["document"] != fresh["document"]
    print("model_append_ok")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir="target") as root:
        a = fixture(Path(root).resolve())
        b = fixture(Path(root).resolve(), True)
        with Viewer(a, timeout=180, exe=args.exe) as viewer:
            check(viewer, a, b)
