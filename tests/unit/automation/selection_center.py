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


def check(v, root, captures):
    doc = v.wait(lambda s: s["document"] is not None and s["rt"] and not s["loading"], timeout=120)["document"]

    def call(name, **args):
        return v.call(name, document=doc, **args)

    def rows():
        return {n["entity"]: n for n in v.call("transform_list")["nodes"]}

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
    group = call("entity_edit", edit=dict(action="create", name="灯组"))["entity"]
    call("transform_translate", entity=group, position=[-.5, 0, .55])
    for e in (red, shade):
        call("entity_edit", edit=dict(action="reparent", entity=e, parent=group))
    # 首项是会被祖先覆盖的红灯；独立蓝灯重复列出。有效原点只有灯组和蓝灯。
    ids = [red, group, blue, blue]
    answer = call("transform_selection_center", entities=ids)
    pivot = answer["pivot"]
    assert answer["document"] == doc and math.dist(pivot, [.25, 0, .55]) < 1e-5, answer
    assert call("transform_selection_center", entities=[blue, group]) == answer
    assert call("transform_selection_center", entities=[group, shade, red])["pivot"] == rows()[group]["world_position"]

    def changed(result, count=3):
        # 灯罩网格和两盏灯各一次；空组不占渲染对象，提交不重复发布预览。
        assert result["document"] == doc and result["updated"] == count, result
        assert not result["rebuilt"] and not result.get("warning"), result

    def measure(angle, tag):
        # 独立解析解：原点围绕 (0.25, 0) 绕 Z 转动。先验证节点，再从实际光追帧取样。
        c, s = math.cos(math.radians(angle)), math.sin(math.radians(angle))
        nodes = rows()
        for e, dx, dy, z in [(group, -.75, 0, .55), (red, -1, 0, .55),
                             (shade, -1, .16, .62), (blue, .75, 0, .55)]:
            expected = [.25 + dx * c - dy * s, dx * s + dy * c, z]
            assert math.dist(nodes[e]["world_position"], expected) < 1e-5, (tag, nodes[e], expected)
        assert nodes[red]["parent"] == group and nodes[shade]["parent"] == group
        image = v.frame(samples=24)
        if captures is not None:
            image.save(captures / f"{tag}.png")

        def sample(x, y):
            # 白板上竖向视野宽 3 米。采样方块约 0.08 米见方。
            cx, cy = round(image.width / 2 + x * image.height / 3), round(image.height * (.5 - y / 3))
            r = max(1, round(image.height / 75))
            return [round(c, 2) for c in ImageStat.Stat(image.crop((cx - r, cy - r, cx + r, cy + r))).mean]

        left = sample(.25 - c, -s)
        right = sample(.25 + .75 * c, .75 * s)
        dark = [sample(-.75, 0), sample(1, 0)] if angle == 90 else [sample(.25, -1), sample(.25, .75)]
        print(tag, "red", left, "blue", right, "off", dark)
        assert left[0] > max(80, 2 * left[2]) and right[2] > max(80, 1.5 * right[0])
        assert max(map(max, dark)) < min(left[0], right[2]) * .1

    def reject(d, entities):
        try:
            v.call("transform_selection_center", document=d, entities=entities)
        except ValueError:
            return
        raise AssertionError((d, entities))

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
    print("selection_center_ok", pivot)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    parser.add_argument("--captures", type=Path, help="另存无界面光追原帧，需要新目录")
    args = parser.parse_args()
    if args.captures is not None:
        args.captures.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        fixture(root)
        with Viewer(str(root / "scene.gltf"), exe=args.exe, timeout=180,
                    startup=("--light-rig", str(root / "rig.json"), str(root))) as viewer:
            check(viewer, root, args.captures)
