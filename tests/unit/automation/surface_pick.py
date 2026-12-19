"""仓库根运行，PYTHONPATH 包含 tools。只用窗口 MCP 和光追帧，不合成桌面输入。"""
import argparse
import math
import os
from pathlib import Path
from tempfile import TemporaryDirectory

from check_mesh_instances import fixture
from viewer_client import Viewer


def check(v, materials):
    state = v.wait(lambda s: s["rt"])
    d = state["document"]
    w, h = state["size"]
    # 模型面 z=0，相机朝向 -Z。用独立的针孔投影选点，不从拾取结果反推像素。
    k = h / (4 * math.tan(math.pi / 6))

    def pixel(x, y):
        return round(w / 2 + x * k), round(h / 2 - y * k)

    def camera(x):
        v.call("camera_view", document=d, eye=[x, 0, 2], target=[x, 0, 0], vertical_fov=60)

    def move(entities, delta):
        v.call("transform_world", document=d, entities=entities, edit={"translation": delta})

    def pick(p):
        return v.call("transform_pick", document=d, pixel=p)["hit"]

    def pointer(p, paint=False):
        return v.call("material_pointer", x=p[0], y=p[1], sample=not paint, paint=paint)

    red, green = pixel(-1.15, .28), pixel(-.65, .28)
    top, bottom = pixel(.9, .28), pixel(.9, -.28)
    gap, slit = pixel(0, .28), pixel(.9, 0)
    camera(0)
    ids = [pick(p)["entity"] for p in (red, top, bottom)]
    assert len(set(ids)) == 3, ids
    if not materials:
        assert all(pick(p)["material_row"] is None for p in (red, top, bottom))
        print("geometry_without_materials_ok")
        return

    v.call("material_panel", open=True, picking=True)
    v.wait(lambda _: any(p["key"] == "material" and p["frames"] for p in v.call("viewer_panels")))

    def surface(frame, p, instance, channel):
        # RGB 只查面内的优势色；不把抗锯齿边缘当作几何拾取依据。
        rgb = frame.getpixel(p)
        assert rgb[channel] > 1.6 * max(c for i, c in enumerate(rgb) if i != channel), (p, rgb)
        hit = pick(p)
        row = 0 if instance == 0 else 1
        assert hit and hit["entity"] == ids[instance] and hit["material_row"] == row, (p, hit)
        sampled = pointer(p)
        assert sampled["selected"] == sampled["target"] == row, (p, hit, sampled)

    def empty(p):
        assert pick(p) is None and pointer(p)["target"] is None, p

    prev = 0
    for x in (0, 1024, 2048):
        if x:
            move(ids, [x - prev, 0, 0])
            camera(x)
        prev = x
        frame = v.frame(8)
        for p, instance, channel in [(red, 0, 0), (green, 0, 1), (top, 1, 2), (bottom, 2, 2),
                                     (pixel(-.45, .28), 0, 1), (pixel(.45, .28), 1, 2)]:
            surface(frame, p, instance, channel)
        empty(gap)
        empty(slit)
        print("offset_m", x, "surfaces=6 empty=2")

    for p in [(w, 0), (0, h), (-1, 0)]:
        for command in (pick, pointer):
            try:
                command(p)
            except ValueError:
                continue
            raise AssertionError((command.__name__, p))

    # 移动上方蓝片挡住红条，撤销和重做都必须立刻换回当前最前面的面。
    move([ids[1]], [-1.8, 0, .5])
    surface(v.frame(8), red, 1, 2)
    empty(top)
    for redo in (False, True, False):
        v.call("transform_history", document=d, redo=redo)
        surface(v.frame(8), red, 1 if redo else 0, 2 if redo else 0)

    # 红绿条纹刷到蓝槽：两片共享材质，因此下方未点选的蓝片也要同时变化。
    applied = pointer(top, paint=True)
    assert applied["target"] == 1 and applied["selected"] == 0, applied
    frame = v.frame(8)
    surface(frame, pixel(.65, .28), 1, 0)
    surface(frame, pixel(1.15, -.28), 2, 1)
    v.call("material_history", document=d, redo=False)
    frame = v.frame(8)
    surface(frame, top, 1, 2)
    surface(frame, bottom, 2, 2)
    print("occlusion_history_shared_paint_ok")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    args = parser.parse_args()
    with TemporaryDirectory() as tmp:
        os.environ["RAYWEFT_CONFIG_DIR"] = tmp
        model = fixture(Path(tmp), separate=True)
        for enabled in (True, False):
            if not enabled:
                os.environ["RAYWEFT_NO_MATERIALS"] = "1"
            with Viewer(model, exe=args.exe, timeout=180) as viewer:
                check(viewer, enabled)
