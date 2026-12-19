"""仓库根运行，PYTHONPATH 指向 tools。夹具沿用 check_ies_insert。"""
import argparse
from pathlib import Path

from PIL import ImageStat

from viewer_client import Viewer


def check(v):
    d = v.wait(lambda s: s["document"] is not None and not s["loading"])["document"]
    near, far = [0, 3, 0], [100, 3, 0]
    path = str(Path("target/ies-profiles/Overhead.ies").resolve())
    lamp = v.call("ies_add", document=d, path=path, position=near)
    assert not lamp["warning"], lamp
    e = lamp["entity"]

    def adjust(stops, document=d, entity=e):
        return v.call("light_edit", document=document, entity=entity,
                      edit=dict(action="exposure", stops=stops))

    def reject(stops, **target):
        try:
            adjust(stops, **target)
        except ValueError:
            return
        raise AssertionError((stops, target))

    def changed(result):
        assert result["updated"] == 1 and result["document"] == d, result
        assert not result["rebuilt"] and not result.get("warning"), result

    def history(redo=False):
        changed(v.call("transform_history", document=d, redo=redo))

    def read():
        return v.call("light_get", document=d, entity=e)

    def level():
        return ImageStat.Stat(v.frame(samples=24).convert("L")).mean[0]

    def pose():
        return next(row for row in v.call("transform_list")["nodes"] if row["entity"] == e)

    # 尽早提交一次，记录是否赶在首次挂接之前；不把冷启动的时序当作断言。
    changed(adjust(1))
    before_rt = not v.call("viewer_snapshot")["rt"]
    bright = level()
    history()
    original = read()
    assert original["kind"] == "photometric" and original["profile_curves"] > 2, original
    assert original["initial"] == original["values"] and original["values"]["intensity"] == 1
    base = level()
    assert bright > base + 1, (bright, base)
    history(True)
    assert abs(level() - bright) < 0.5
    changed(v.call("transform_translate", document=d, entity=e, position=far))
    moved = level()
    assert moved < base - 1 and pose()["position"] == far, (base, moved)
    changed(adjust(-1))
    assert read() == original and pose()["position"] == far
    history()
    assert read()["values"]["intensity"] == 2 and pose()["position"] == far
    history()
    restored = level()
    assert abs(restored - bright) < 0.5 and pose()["position"] == near
    history()
    assert read() == original and abs(level() - base) < 0.5

    # 拒绝、零档、取消拖动均不得消耗重做分支。
    reject(1, document=d + 1)
    reject(200)
    reject(-200)
    assert adjust(0)["updated"] == 0
    drag = v.call("transform_drag_begin", document=d, entities=[e])
    reject(-1)
    v.call("transform_drag_cancel", document=d, session=drag["session"])
    for value, position in [(2, near), (2, far), (1, far)]:
        history(True)
        assert read()["values"]["intensity"] == value and pose()["position"] == position
    assert read() == original

    # 过期句柄不能打断预览。合法请求退出预览，编辑原始灯光而非临时姿态。
    layer = dict(kind="oscillation", enabled=True, values=[-100, 0, 0, 4])
    v.call("modifier_edit", document=d, entity=e, edit=dict(action="set", layer=layer))
    v.call("modifier_playback", document=d, control=dict(action="seek", seconds=1))
    reject(1, entity="0")
    reject(1, document=d + 1)
    assert v.call("modifier_list", document=d)["playback"]["active"]
    assert pose()["world_position"] == near
    changed(adjust(1))
    assert not v.call("modifier_list", document=d)["playback"]["active"]
    assert pose()["world_position"] == far and read()["values"]["intensity"] == 2
    assert level() < base - 1
    print("ies_stops_ok", dict(before_rt=before_rt, curves=original["profile_curves"],
                               base=base, bright=bright, far=moved, restored=restored))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    args = parser.parse_args()
    with Viewer("target/receiver125/glass.gltf", exe=args.exe, timeout=180,
                startup=("--light-rig", "target/receiver125/sun127.json", "target/receiver125")) as viewer:
        check(viewer)
