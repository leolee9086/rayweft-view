"""真实窗口测配光灯历史。夹具：receiver125/glass.gltf、sun127.json、ies-profiles/Overhead.ies。"""
import argparse
from pathlib import Path

from PIL import ImageStat

from viewer_client import Viewer


def rejected(action):
    try:
        action()
    except ValueError:
        return
    raise AssertionError("意外接受已失效的请求")


def check(v):
    state = v.wait(lambda s: s["document"] is not None)
    d = state["document"]
    path = str(Path("target/ies-profiles/Overhead.ies").resolve())
    near, far = [0, 3, 0], [100, 3, 0]

    def rows():
        return {n["entity"]: n for n in v.call("transform_list")["nodes"]}

    def tree():
        return v.call("entity_tree", document=d)

    def add(pos):
        lamp = v.call("ies_add", document=d, path=path, position=pos)
        assert not lamp["warning"], lamp
        return lamp

    def move(e, pos):
        return v.call("transform_translate", document=d, entity=e, position=pos)

    def history(redo=False):
        change = v.call("transform_history", document=d, redo=redo)
        assert change["updated"] == 1 and not change["rebuilt"] and not change.get("warning"), change
        return change

    def level():
        return ImageStat.Stat(v.frame(samples=24).convert("L")).mean[0]

    def absent(e):
        assert e not in rows()
        t = tree()
        assert t["selected"] is None and all(n["entity"] != e for n in t["nodes"]), t
        rejected(lambda: move(e, near))

    # 小场景或热缓存可能在首个命令之前就完成光追；仅依据实际时序报告早建覆盖。
    a = add(near)
    keep = a["entity"]
    assert move(keep, far)["updated"] == 1
    b = add(near)
    pending = b["entity"]
    history()
    print("initial_bound", a["bound"], "undo_before_rt", not v.call("viewer_snapshot")["rt"])
    absent(pending)
    dark = level()
    assert rows()[keep]["position"] == far
    assert any(n["kind"] == "camera" for n in rows().values())
    history(True)
    assert rows()[pending]["kind"] == "light" and tree()["selected"] == pending
    first = level()
    assert first > dark + 1, (first, dark)
    history()

    # 旧灯仍能移动；新编辑会释放被撤销的创建记录。
    assert move(keep, near)["updated"] == 1
    survivor = level()
    assert abs(survivor - first) < 1, (survivor, first)
    rejected(lambda: history(True))
    rejected(lambda: move(pending, near))
    history()
    assert rows()[keep]["position"] == far

    # 已就绪后热插，连续撤销移动和创建；失败导入保留当前重做分支。
    hot = add(near)
    e = hot["entity"]
    assert hot["bound"] and e not in (keep, pending) and not hot["rebuilt"], hot
    lit = level()
    assert abs(lit - first) < 1, (first, lit)
    change = move(e, far)
    assert change["updated"] == 1 and not change["rebuilt"], change
    moved = level()
    history()
    restored = level()
    assert abs(restored - lit) < 1 and restored > moved + 1, (moved, restored, lit)
    removed = history()
    absent(e)
    unlit = level()
    assert abs(unlit - dark) < 1 and abs(unlit - moved) < 1, (dark, moved, unlit)
    rejected(lambda: v.call("ies_add", document=d, path=path + ".missing.ies", position=near))
    inserted = history(True)
    assert rows()[e]["position"] == near and tree()["selected"] == e
    relit = level()
    assert abs(relit - lit) < 1, (lit, relit)
    history(True)
    assert rows()[e]["position"] == far
    print("luma dark/first/old/hot/moved/undo/removed/redone",
          dark, first, survivor, lit, moved, restored, unlit, relit)
    # 灯具从远处移动到接收面上方。验证动画在实际光追场景中更新了配光。
    layer = dict(kind="oscillation", enabled=True, values=[-100, 0, 0, 4])
    v.call("modifier_edit", document=d, entity=e, edit=dict(action="set", layer=layer))
    sample = v.call("modifier_playback", document=d, control=dict(action="seek", seconds=1))
    animated = level()
    assert sample["updated"] == 1 and not sample["rebuilt"], sample
    assert rows()[e]["position"] == far and rows()[e]["world_position"] == near
    v.call("modifier_playback", document=d, control=dict(action="stop"))
    stopped = level()
    assert abs(animated - lit) < 1 and abs(stopped - dark) < 1 and animated > stopped + 1
    print("ies_animation", animated, stopped, sample)
    # 动态 IES 和启动方向光挂在同一组合。删除时自动停止预览，恢复后仍能按原句柄采样。
    def edit(action, **args):
        return v.call("entity_edit", document=d, edit=dict(action=action, **args))

    sun = next(i for i, row in rows().items() if row["kind"] == "light" and i not in (e, keep))
    group = edit("create", name="一楼 · 混合灯组")["entity"]
    for entity in [sun, e]:
        edit("reparent", entity=entity, parent=group)
    move(e, near)
    before = level()
    v.call("modifier_playback", document=d, control=dict(action="seek", seconds=1))
    deleted = edit("delete", entity=group)
    assert not {group, sun, e}.intersection(rows()), deleted
    assert not v.call("modifier_list", document=d)["playback"]["active"]
    off = level()
    undo = v.call("transform_history", document=d, redo=False)
    restored = level()
    assert abs(restored - before) < 1 and restored > off + 1, (before, off, restored)
    assert rows()[sun]["parent"] == group and rows()[e]["parent"] == group
    assert v.call("modifier_list", document=d, entity=e)["layers"] == [layer]
    v.call("modifier_playback", document=d, control=dict(action="seek", seconds=1))
    assert level() < restored - 1
    v.call("modifier_playback", document=d, control=dict(action="stop"))
    print("light_branch", before, off, restored, deleted, undo)

    # 参数走和窗口相同的 ECS 事务，先比较原始配光，再验证亮度、暖冷色偏与历史。
    def state_lamp(i=e):
        return v.call("light_get", document=d, entity=i)

    def light(i=e, action="set", **values):
        return v.call("light_edit", document=d, entity=i, edit=dict(action=action, **values))

    def rgb():
        return ImageStat.Stat(v.frame(samples=24).convert("RGB")).mean

    original = state_lamp()
    assert original["kind"] == "photometric" and original["profile_curves"] > 2, original
    assert state_lamp(sun)["unit"] == "lx"
    light(sun, intensity=2.5, angular_diameter=0.53)
    assert state_lamp(sun)["values"]["intensity"] == 2.5
    history()
    assert state_lamp(sun)["values"]["intensity"] == 1
    rejected(lambda: light(kelvin=999))
    rejected(lambda: light(color=[1, 0, 0], kelvin=3000))
    hot = light(intensity=4)
    assert hot["updated"] == 1 and not hot["rebuilt"], hot
    bright = level()
    assert bright > restored * 1.25, (bright, restored)
    assert light(intensity=4)["updated"] == 0
    history()
    assert state_lamp()["values"] == original["values"]
    history(True)
    assert state_lamp()["values"]["intensity"] == 4
    neutral = rgb()
    light(kelvin=2700)
    warm = rgb()
    light(kelvin=10000)
    cool = rgb()
    # 用同场同强度白灯做参照，隔离材质、曝光和色调映射；另验算光源线性通道方向。
    color = state_lamp()["emission_color"]
    print("lamp_edit", original["profile_curves"], restored, bright, warm, neutral, cool, hot)
    assert color[2] > color[0] and warm[0] > neutral[0] > cool[0] and warm[2] < neutral[2] < cool[2]
    assert warm[0]*cool[2] > 2*warm[2]*cool[0]
    light(enabled=False)
    unlit = level()
    assert unlit < bright * 0.2 and state_lamp()["values"]["kelvin"] == 10000, unlit
    history()
    assert state_lamp()["values"]["enabled"]
    light(action="reset")
    assert state_lamp() == original and abs(level()-restored) < 1
    print("lamp_reset", unlit, original["values"])
    print("ies_ok", e, removed, inserted)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    args = parser.parse_args()
    with Viewer("target/receiver125/glass.gltf", exe=args.exe, timeout=180,
                startup=("--light-rig", "target/receiver125/sun127.json", "target/receiver125")) as viewer:
        check(viewer)
