"""真实视口：同一盏灯的光域网跟随透视，灯泡保持可读。仓库根目录运行，PYTHONPATH=tools。"""
import argparse
import base64
import io
import tempfile
from pathlib import Path

from PIL import Image

from selection_center import fixture
from viewer_client import Viewer


def check(v, root, captures, baseline):
    doc = v.wait(lambda s: s["document"] is not None and s["rt"] and not s["loading"], timeout=120)["document"]

    def call(name, **args):
        return v.call(name, document=doc, **args)

    def snap(name):
        v.wait(lambda s: s["samples"] >= 6)
        data = v.tool("viewer_screenshot", ui=True)["data"]
        image = Image.open(io.BytesIO(base64.b64decode(data))).convert("RGB")
        if captures:
            image.save(captures / f"{name}.png")
        return image

    def view(depth):
        call("camera_view", eye=[0, 0, .5 + depth], target=[0, 0, .5], vertical_fov=53.130102)

    view(2)
    lamp = call("ies_add", position=[0, 0, .5], path=str((root / "spot.ies").resolve()))
    assert lamp["bound"] and not lamp["warning"], lamp
    extents = []
    for depth in (2, 8):
        view(depth)
        image = snap(f"web-{depth}m")
        # 光轴朝下，量中心下方蓝青色网线最远点，忽略上方的绿色移动手柄。
        x, y = image.width // 2, image.height // 2
        pixels = image.load()
        web = [j - y for j in range(y + 4, image.height - 30) for i in range(x - 80, x + 81)
               for r, g, b in [pixels[i, j]] if b > r + 32 and g > r + 21 and b > g]
        extents.append(max(web, default=0))
    other = next(n["entity"] for n in v.call("transform_list")["nodes"] if n["name"] == "shade")
    call("entity_tree", select=other)
    idle = snap("idle-8m")
    print("web_px", extents, "size", image.size)
    if baseline:
        return
    near, far = extents
    assert far > 0 and 3.5 < near / far < 4.5, extents
    assert abs(near - image.height * .5 / 2) <= 6 and abs(far - image.height * .5 / 8) <= 4, extents
    center = [x, y]
    entity = lamp["entity"]

    def pick(pixel, **kwargs):
        return call("transform_pick", pixel=pixel, **kwargs)["hit"]

    def bulb(frame, pixel):
        # 白色灯丝位于暗底；不把手柄、光斑或工具栏算进轮廓。
        cx, cy = pixel
        points = [(i, j) for j in range(cy - 20, cy + 21) for i in range(cx - 16, cx + 17)
                  if min(frame.getpixel((i, j))) > 150]
        assert points, pixel
        rows = [j for _, j in points]
        return max(rows) - min(rows) + 1

    idle_height = bulb(idle, center)
    assert 14 <= idle_height <= 40, idle_height
    assert call("entity_tree")["selected"] == other
    assert pick(center, markers=True) == {"entity": entity, "marker": True, "editable": True}
    assert call("entity_tree")["selected"] == other
    plane = pick(center)
    assert plane["entity"] != entity and "material_row" in plane, plane
    assert pick([x - 28, y], markers=True)["entity"] == plane["entity"]
    assert pick(center, markers=True, select=True)["entity"] == entity
    assert call("entity_tree")["selected"] == entity
    v.call("viewer_panels", key="properties", open=False)
    view(2)
    closed = snap("closed-2m")
    assert bulb(closed, center) == idle_height
    assert pick(center, markers=True)["entity"] == entity
    clean = v.capture()
    if captures:
        clean.save(captures / "clean-2m.png")
    assert clean.crop((x - 12, y - 12, x + 12, y + 12)).convert("L").getextrema()[1] < 80

    # 变更父级姿态后，图标和命中一起移动。
    group = call("entity_edit", edit=dict(action="create", name="灯座"))["entity"]
    call("entity_edit", edit=dict(action="reparent", entity=entity, parent=group))
    call("transform_world", entities=[group], edit={"translation": [.5, 0, 0]})
    v.call("viewer_panels", key="properties", open=False)
    moved = snap("moved-2m")
    dest = [x + round(image.height / 4), y]
    assert bulb(moved, dest) == idle_height
    assert pick(dest, markers=True)["entity"] == entity
    assert pick(center, markers=True)["entity"] == plane["entity"]
    # 吸管只看场景；普通点击也不能在吸管工作时抢走灯后面的面。
    v.call("material_panel", open=True, picking=True)
    v.wait(lambda s: s["panel"]["picking"])
    hit = pick(dest, markers=True)
    assert hit["entity"] == plane["entity"] and hit["material_row"] is not None, hit
    sample = v.call("material_pointer", x=dest[0], y=dest[1], sample=True, paint=False)
    assert sample["target"] == hit["material_row"], sample
    v.call("material_panel", open=False, picking=False)
    call("entity_edit", edit=dict(action="delete", entity=entity))
    snap("deleted")
    assert pick(dest, markers=True)["entity"] == plane["entity"]
    call("transform_history", redo=False)
    v.call("viewer_panels", key="properties", open=False)
    snap("restored")
    assert pick(dest, markers=True)["entity"] == entity
    print("markers_ok", "bulb_px", idle_height, "anchor", dest, "material", hit["material_row"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    parser.add_argument("--captures", type=Path, help="另存视口原帧，需要新目录")
    parser.add_argument("--baseline", action="store_true", help="仅测量旧版本，不执行新版断言")
    args = parser.parse_args()
    if args.captures is not None:
        args.captures.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        fixture(root)
        with Viewer(str(root / "scene.gltf"), exe=args.exe, timeout=180,
                    startup=("--light-rig", str(root / "rig.json"), str(root))) as viewer:
            check(viewer, root, args.captures, args.baseline)
