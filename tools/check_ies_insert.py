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
    print("ies_ok", e, removed, inserted)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    args = parser.parse_args()
    with Viewer("target/receiver125/glass.gltf", exe=args.exe, timeout=180,
                startup=("--light-rig", "target/receiver125/sun127.json", "target/receiver125")) as viewer:
        check(viewer)
