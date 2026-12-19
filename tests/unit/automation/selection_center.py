"""仓库根目录设置 PYTHONPATH=tools，运行本脚本。自建几何、配光和灯组，需硬件光追。"""
import argparse
import json
import math
from pathlib import Path
import struct
import tempfile

from PIL import ImageStat

from viewer_client import Viewer


def fixture(root):
    # 白板和小灯罩共用网格，灯罩略偏离光轴，避免遮挡相机的测量区。
    data = struct.pack("<24f6H", -2, -2, 0, 2, -2, 0, 2, 2, 0, -2, 2, 0,
                       *([0, 0, 1] * 4), 0, 1, 2, 0, 2, 3)
    (root / "plane.bin").write_bytes(data)
    scene = dict(
        asset={"version": "2.0"}, scene=0, scenes=[dict(nodes=[0, 1])],
        nodes=[dict(mesh=0, name="receiver"),
               dict(mesh=0, name="shade", scale=[.01] * 3, translation=[-.75, .16, .62])],
        meshes=[dict(primitives=[dict(indices=2, material=0, attributes=dict(POSITION=0, NORMAL=1))])],
        materials=[dict(doubleSided=True, pbrMetallicRoughness=dict(
            baseColorFactor=[.5, .5, .5, 1], metallicFactor=0, roughnessFactor=1))],
        buffers=[dict(uri="plane.bin", byteLength=len(data))],
        bufferViews=[dict(buffer=0, byteOffset=i, byteLength=n) for i, n in [(0, 48), (48, 48), (96, 12)]],
        accessors=[dict(bufferView=0, componentType=5126, type="VEC3", count=4,
                        min=[-2, -2, 0], max=[2, 2, 0]),
                   dict(bufferView=1, componentType=5126, type="VEC3", count=4),
                   dict(bufferView=2, componentType=5123, type="SCALAR", count=6)],
    )
    (root / "scene.gltf").write_text(json.dumps(scene), encoding="utf8")
    rig = dict(graph=[dict(type="DirectionalLight", irradiance=.001, angularSize=0, castShadow=True)])
    (root / "rig.json").write_text(json.dumps(rig), encoding="utf8")
    (root / "spot.ies").write_text(
        "IESNA:LM-63-2002\nTILT=NONE\n1 1000 1 5 1 1 2 0 0 0\n"
        "1 1 10\n0 10 30 90 180\n0\n5 5 0 0 0\n", encoding="ascii")


def check(v, root, captures, depth, diagnose):
    doc = v.wait(lambda s: s["document"] is not None and s["rt"] and not s["loading"], timeout=120)["document"]

    def call(name, **args):
        return v.call(name, document=doc, **args)

    def rows():
        nodes = {}
        offset = 0
        while True:
            page = v.call("transform_list", offset=offset)
            assert page["document"] == doc
            nodes.update((n["entity"], n) for n in page["nodes"])
            offset = page["next"]
            if offset is None:
                return nodes

    def add(x, color):
        lamp = call("ies_add", position=[x, 0, .55], path=str((root / "spot.ies").resolve()))
        assert lamp["bound"] and not lamp["warning"], lamp
        e = lamp["entity"]
        # 默认光轴朝 -Y，绕 X 转到 -Z，直射白板。
        call("transform_pose", entity=e, edit=dict(rotate_deg=[90, 0, 0]))
        call("light_edit", entity=e, edit=dict(action="set", color=color))
        return e

    call("camera_view", eye=[0, 0, 3], target=[0, 0, 0], vertical_fov=math.degrees(2 * math.atan(.5)))
    shade = next(e for e, n in rows().items() if n["name"] == "shade")
    red = add(-.75, [1, 0, 0])
    blue = add(1, [0, 0, 1])

    def group_at(name, parent):
        return call("entity_edit", edit=dict(action="create", name=name, parent=parent))["entity"]

    # 共享的外层不入选，灯组下的内层与红灯、灯罩一起入选。
    # 内外两条父链分别检查“共祖但互不覆盖”和“有祖先覆盖”。
    outer = None
    for i in range(depth):
        outer = group_at(f"外层{i}", outer)
    if outer is not None:
        call("entity_edit", edit=dict(action="reparent", entity=blue, parent=outer))
    group = group_at("灯组", outer)
    call("transform_translate", entity=group, position=[-.5, 0, .55])
    inner = []
    mount = group
    for i in range(depth):
        mount = group_at(f"内层{i}", mount)
        inner.append(mount)
    for e in (red, shade):
        call("entity_edit", edit=dict(action="reparent", entity=e, parent=mount))
    # 首项被祖先覆盖，蓝灯重复列出。有效原点只有灯组和蓝灯。
    ids = [red, *reversed(inner), group, blue, blue]
    if inner:
        ids.append(shade)
    answer = call("transform_selection_center", entities=ids)
    pivot = answer["pivot"]
    assert answer["document"] == doc and math.dist(pivot, [.25, 0, .55]) < 1e-5, answer
    assert call("transform_selection_center", entities=[blue, group]) == answer
    assert call("transform_selection_center", entities=ids[::-1]) == answer
    assert call("transform_selection_center", entities=[group, shade, red])["pivot"] == rows()[group]["world_position"]

    def changed(result, count=3):
        # 灯罩网格和两盏灯各一次；空组不占渲染对象，提交不重复发布预览。
        assert result["document"] == doc and result["updated"] == count, result
        assert not result["rebuilt"] and not result.get("warning"), result

    def measure(angle, tag, shift=0):
        # 独立解析解：位移后的根原点中点，不读命令返回值来预测位置。
        x0 = .25 + shift
        c, s = math.cos(math.radians(angle)), math.sin(math.radians(angle))
        nodes = rows()
        for e, dx, dy, z in [(group, -.75, 0, .55), (red, -1, 0, .55),
                             (shade, -1, .16, .62), (blue, .75, 0, .55)]:
            expected = [x0 + dx * c - dy * s, dx * s + dy * c, z]
            assert math.dist(nodes[e]["world_position"], expected) < 1e-5, (tag, nodes[e], expected)
        assert nodes[red]["parent"] == mount and nodes[shade]["parent"] == mount
        assert nodes[blue]["parent"] == outer and nodes[group]["parent"] == outer
        for child in inner:
            assert math.dist(nodes[child]["world_position"], nodes[group]["world_position"]) < 1e-5
            assert nodes[child]["position"] == [0, 0, 0]

        def sample(image, x, y):
            # 白板上竖向视野宽 3 米。采样方块约 0.08 米见方。
            cx, cy = round(image.width / 2 + x * image.height / 3), round(image.height * (.5 - y / 3))
            r = max(1, round(image.height / 75))
            return [round(c, 2) for c in ImageStat.Stat(image.crop((cx - r, cy - r, cx + r, cy + r))).mean]

        # 截图与查询是两个请求，记录采样范围，不把目标帧数误写成实际帧数。
        probe = tag == "shift" and diagnose is not None
        failed = []
        for budget in ((4, 12, 24, 48, 96, 128) if probe else (24,)):
            before = v.wait(lambda s: s["rt"] and s["samples"] >= budget)["samples"]
            image = v.capture()
            after = v.call("viewer_snapshot")["samples"] if probe else before
            if captures is not None:
                name = tag if budget == 24 else f"{tag}_{budget}"
                image.save(captures / f"{name}.png")

            left = sample(image, x0 - c, -s)
            right = sample(image, x0 + .75 * c, .75 * s)
            # 正交位置和移动前同角度的旧灯位都要暗，避免残灯或绕旧枢轴转动。
            dark = ([sample(image, x0 + 1, 0), sample(image, x0 - .75, 0)] if angle == 90
                    else [sample(image, x0, -1), sample(image, x0, .75)])
            if shift:
                dark.extend([sample(image, .25 - c, -s), sample(image, .25 + .75 * c, .75 * s)])
            print(tag, "budget", budget, "samples", (before, after) if probe else before,
                  "red", left, "blue", right, "off", dark)
            if budget >= 24:
                assert left[0] > max(80, 2 * left[2]) and right[2] > max(80, 1.5 * right[0])
                if max(map(max, dark)) >= min(left[0], right[2]) * .1:
                    failed.append((budget, before, dark))
        assert not failed, (tag, failed)

    def reject(d, entities, name="transform_selection_center", **args):
        try:
            v.call(name, document=d, entities=entities, **args)
        except ValueError:
            return
        raise AssertionError((name, d, entities, args))

    measure(0, "start")
    # 不指定枢轴时，仍按首项（哪怕是被覆盖的子级）开始手势。
    default = call("transform_drag_begin", entities=ids)
    assert default["pivot"] == rows()[red]["world_position"]
    call("transform_drag_cancel", session=default["session"])
    drag = call("transform_drag_begin", entities=ids, constraint="rotate_z", pivot=pivot)
    assert drag["pivot"] == pivot
    for angle in (90, 180):
        changed(call("transform_drag_preview", session=drag["session"], offset=[0, 0, angle]))
        measure(angle, f"preview{angle}")
        # 查询预览中的实体不结束手势，也不改变拖动时冻结的枢轴。
        assert math.dist(call("transform_selection_center", entities=ids)["pivot"], pivot) < 1e-5
    changed(call("transform_drag_commit", session=drag["session"]), count=0)
    changed(call("transform_history", redo=False))
    measure(0, "undo")
    reject(doc + 1, ids)
    reject(doc, [])
    reject(doc, [group, "0"])
    reject(doc, [red, "invalid"])
    assert call("transform_selection_center", entities=ids) == answer
    changed(call("transform_history", redo=True))
    measure(180, "redo")
    changed(call("transform_world", entities=ids, edit=dict(pivot=pivot, rotate_deg=[0, 0, -90])))
    measure(90, "world")
    changed(call("transform_history", redo=False))
    measure(180, "undo_world")

    # 保持兼容：世界增量省略两种枢轴参数时绕世界原点。用偏心灯组排除误用选集中心。
    changed(call("transform_world", entities=ids, edit=dict(rotate_deg=[0, 0, 90])))
    assert math.dist(rows()[group]["world_position"], [0, 1, .55]) < 1e-5
    changed(call("transform_history", redo=False))

    # 从 180° 开始，横移后应围绕新中心 (-0.15, 0) 而不是旧中心或世界原点转动。
    shift = -.4
    moved = [pivot[0] + shift, 0, .55]
    auto = dict(entities=ids, pivot_mode="selection_center")
    turn = dict(rotate_deg=[0, 0, -90])
    if diagnose == "settled":
        v.wait(lambda s: s["rt"] and s["samples"] >= 128)
    changed(call("transform_world", **auto, edit=dict(translation=[shift, 0, 0])))
    measure(180, "shift", shift)
    drag = call("transform_drag_begin", **auto, constraint="rotate_z")
    assert math.dist(drag["pivot"], moved) < 1e-5, drag
    changed(call("transform_drag_preview", session=drag["session"], offset=[0, 0, -90]))
    measure(90, "follow_preview", shift)
    changed(call("transform_drag_cancel", session=drag["session"]))
    measure(180, "follow_cancel", shift)
    changed(call("transform_world", **auto, edit=turn))
    measure(90, "follow_world", shift)
    changed(call("transform_history", redo=False))
    measure(180, "follow_undo", shift)
    reject(doc, ids, "transform_world", pivot_mode="selection_center", edit=dict(pivot=pivot, **turn))
    reject(doc, ids, "transform_drag_begin", pivot_mode="selection_center", pivot=pivot)
    reject(doc + 1, ids, "transform_world", pivot_mode="selection_center", edit=turn)
    reject(doc + 1, ids, "transform_drag_begin", pivot_mode="selection_center")
    assert call("transform_drag_status")["drag"] is None
    changed(call("transform_history", redo=True))
    measure(90, "follow_redo", shift)

    # 动画采样不写编辑基。非法请求不应打断预览；合法手势应先恢复再解析枢轴。
    layer = dict(kind="oscillation", enabled=True, values=[.6, 0, 0, 4])
    call("modifier_edit", entity=blue, edit=dict(action="set", layer=layer))
    paused = call("modifier_playback", control=dict(action="seek", seconds=1))["playback"]
    preview = call("transform_selection_center", entities=ids)["pivot"]
    assert math.dist(preview, [moved[0] + .3, 0, .55]) < 1e-5, preview
    reject(doc, ids, "transform_world", pivot_mode="selection_center", edit=dict(pivot=pivot, **turn))
    reject(doc, ids, "transform_drag_begin", pivot_mode="selection_center", pivot=pivot)
    reject(doc, [blue, "invalid"], "transform_drag_begin", pivot_mode="selection_center")
    assert call("modifier_list")["playback"] == paused
    assert call("transform_selection_center", entities=ids)["pivot"] == preview
    drag = call("transform_drag_begin", **auto, constraint="rotate_z")
    assert math.dist(drag["pivot"], moved) < 1e-5, drag
    call("transform_drag_cancel", session=drag["session"])
    measure(90, "after_animation", shift)
    print("selection_center_ok", pivot, "moved", moved, "preview", preview, "depth", depth)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    parser.add_argument("--captures", type=Path, help="另存无界面光追原帧，需要新目录")
    parser.add_argument("--depth", type=int, default=0, help="灯组外、内各加多少层组合，默认不加")
    parser.add_argument("--diagnose", choices=("rapid", "settled"),
                        help="连续操作或等旧画面稳定后平移，逐档检查旧光斑")
    args = parser.parse_args()
    if args.depth < 0:
        parser.error("层数不能为负")
    if args.captures is not None:
        args.captures.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        fixture(root)
        with Viewer(str(root / "scene.gltf"), exe=args.exe, timeout=180,
                    startup=("--light-rig", str(root / "rig.json"), str(root))) as viewer:
            check(viewer, root, args.captures, args.depth, args.diagnose)
