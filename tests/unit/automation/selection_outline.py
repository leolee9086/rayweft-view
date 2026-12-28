"""真实窗口的选择线解析几何回归。仓库根目录 PYTHONPATH=tools，需硬件光追和 Pillow。"""
import argparse
import base64
import io
import json
import math
import struct
import tempfile
from pathlib import Path

from PIL import Image
from viewer_client import Viewer


def quad(x0, y0, x1, y1, z=0):
    return [(x0, y0, z), (x1, y0, z), (x1, y1, z), (x0, y1, z)]


def fixture(root):
    data = bytearray()
    views, accessors, meshes = [], [], []

    def put(values, kind="VEC3"):
        n = len(values[0])
        buf = b"".join(struct.pack(f"<{n}f", *v) for v in values)
        views.append(dict(buffer=0, byteOffset=len(data), byteLength=len(buf)))
        data.extend(buf)
        accessors.append(dict(bufferView=len(views)-1, componentType=5126, type=kind,
                              count=len(values), min=list(map(min, zip(*values))), max=list(map(max, zip(*values)))))
        return len(views)-1

    def mesh(faces, material=0):
        # 所有三角面断开，且逐三角换 UV 和着色法线；渲染器不能据此画对角线。
        positions, normals, uv = [], [], []
        for face in faces:
            positions.extend(face[i] for i in [0, 1, 2, 0, 2, 3])
            normals.extend([(0, 0, 1)]*3 + [(.8, 0, .6)]*3)
            uv.extend([(0, 0), (1, 0), (1, 1), (0, 0), (1, 1), (0, 1)])
        attributes = dict(POSITION=put(positions), NORMAL=put(normals), TEXCOORD_0=put(uv, "VEC2"))
        meshes.append(dict(primitives=[dict(material=material, attributes=attributes)]))
        return len(meshes)-1

    # 镂空框：水平条与竖条接缝是共面的；小片向前凸起，产生平行面的自遮挡。
    frame = mesh([quad(-1.2, -.9, 1.2, -.5), quad(-1.2, .5, 1.2, .9),
                  quad(-1.2, -.5, -.75, .5), quad(.75, -.5, 1.2, .5),
                  quad(-.48, .56, .48, .69, .12), quad(-.32, -.5, -.314, .5)])
    # 两侧在 x=0 形成 90° 脊线，侧面没有额外拓扑信息。
    roof = mesh([[(-.55, -.45, 0), (0, -.45, .55), (0, .45, .55), (-.55, .45, 0)],
                 [(0, -.45, .55), (.55, -.45, 0), (.55, .45, 0), (0, .45, .55)]])
    bar = mesh([quad(-.09, -.94, .09, .94)], 1)
    # 半圆柱：每个相邻面仅转 3°。
    arc = [(.42*math.sin(math.pi*i/60), .42*math.cos(math.pi*i/60)) for i in range(-30, 31)]
    drum = mesh([[(x, -.46, z), (u, -.46, w), (u, .46, w), (x, .46, z)]
                 for (x, z), (u, w) in zip(arc, arc[1:])])
    # 用小型建筑构件进行一次透视观察，三个朝向都必须有结构线。
    def box(x, y, z, a, b, c):
        back, face = quad(x, y, a, b, z), quad(x, y, a, b, c)
        return [back[::-1], face] + [[back[i-1], back[i], face[i], face[i-1]] for i in range(4)]
    window = mesh(box(-.9, -.9, -.2, -.75, .9, .22) + box(.75, -.9, -.2, .9, .9, .22)
                  + box(-.75, .73, -.2, .75, .9, .22) + box(-.75, -.9, -.2, .75, -.75, .22)
                  + box(-.04, -.75, -.1, .04, .73, .14) + box(-.75, .18, -.1, .75, .26, .14)
                  + box(-1., -1., -.3, 1., -.9, .35))
    cutout = mesh([quad(-.7, -.7, .7, .7)], 2)
    nodes = [dict(name="assembly", children=[1, 2, 3, 4, 5]),
             dict(name="frame", mesh=frame, translation=[-1.27, .2, 0]),
             dict(name="roof", mesh=roof, translation=[.81, .57, 0]),
             dict(name="drum", mesh=drum, translation=[.81, -.61, 0], scale=[-1.2, .9, 1]),
             dict(name="window", mesh=window, translation=[2.62, 0, 0]),
             dict(name="copy", mesh=roof, translation=[-1.27, -.99, 0], scale=[.93, .5, .95]),
             dict(name="blocker", mesh=bar, translation=[-.53, .2, .82]),
             dict(name="cutout", mesh=cutout, translation=[-4.4, 0, 0])]
    scene = dict(asset={"version": "2.0"}, scene=0, scenes=[dict(nodes=[0, 6, 7])], nodes=nodes,
                 meshes=meshes, accessors=accessors, bufferViews=views,
                 buffers=[dict(uri="test.bin", byteLength=len(data))],
                 materials=[dict(doubleSided=True, pbrMetallicRoughness=dict(
                     baseColorFactor=[v, v, v, 1], metallicFactor=0, roughnessFactor=.65)) for v in (.58, .15)])
    mask = Image.new("RGBA", (64, 64), "white")
    mask.paste((255, 255, 255, 0), (16, 16, 48, 48))
    mask.save(root / "mask.png")
    scene.update(textures=[dict(source=0)], images=[dict(uri="mask.png")])
    scene["materials"].append(dict(doubleSided=True, alphaMode="MASK", alphaCutoff=.5,
                                   pbrMetallicRoughness=dict(baseColorTexture=dict(index=0))))
    (root / "test.bin").write_bytes(data)
    (root / "scene.gltf").write_text(json.dumps(scene), encoding="utf8")


def verify(group, single, moved, restored, far, perspective, traced, clean, cutout, exposed):
    w, h = group.size

    def ink(rgb):
        r, g, b = rgb
        return r - b > 55 and r - g > 18 and g - b > 12

    def column(img, x, y0, y1, distance=4., z=0.):
        scale = h/(distance-z)
        u = round(w/2+x*scale)
        rows = range(round(h/2-y1*scale), round(h/2-y0*scale))
        hits = [sum(ink(img.getpixel((i, y))) for i in range(u-3, u+3)) for y in rows]
        assert hits and all(hits), (x, min(hits, default=None))
        return sum(hits)/len(hits)

    def empty(img, x0, y0, x1, y1):
        u = lambda x: round(w/2+x*h/4)
        v = lambda y: round(h/2-y*h/4)
        region = img.crop((u(x0), v(y1), u(x1), v(y0)))
        pixels = region.load()
        count = sum(ink(pixels[x, y]) for x in range(region.width) for y in range(region.height))
        assert count == 0, ((x0, y0, x1, y1), count)

    # 独立投影公式。外边、孔、约 1 像素宽杆、平行面自遮挡，以及 90° 折棱。
    widths = []
    for img in (group, traced):
        widths.append(column(img, -2.47, -.58, .81))
        column(img, -2.02, -.21, .65)
        column(img, -1.587, -.21, .65)
        column(img, -1.75, .78, .87, z=.12)
        widths.append(column(img, .81, .23, .88, z=.55))
        empty(img, -.755, -.18, -.578, .54)  # 透出的只有选区线，不能填满孔或给遮挡者着色
        empty(img, -.8, .82, -.51, 1.03)     # 遮挡者两侧不能生成轮廓
        empty(img, -2.42, -.59, -2.07, 1.02)  # 共面拼接、UV、三角剖分、着色法线缝
        empty(img, .44, -.94, 1.16, -.26)    # 镜像且非均匀缩放的 60 段圆弧内部
    column(cutout, -.35, -.25, .25, distance=2.)
    column(cutout, .35, -.25, .25, distance=2.)
    empty(cutout, -.5, -.5, .5, .5)
    # 同一段孔边在墙后、墙移开后都必须连续，前景不能截断选中物轮廓。
    column(exposed, -.52, -.15, .56)
    row = round(h/2-.7*h/4)
    for img in (group, traced, exposed):
        assert all(any(ink(img.getpixel((x, y))) for y in range(row-2, row+3))
                   for x in range(round(w/2-.75*h/4), round(w/2-.58*h/4)))
    empty(single, -2.55, -1.5, -.21, 1.2)     # 同一个网格的第二个实例不亮
    for img in (single, restored):
        column(img, .81, .23, .88, z=.55)
    column(moved, 1.21, .23, .88, z=.55)
    empty(moved, .76, .27, .86, .81)
    widths.append(column(far, -2.47, -.58, .81, distance=7.))
    assert max(widths) <= 4 and abs(widths[0]-widths[-1]) <= 1, widths
    # 边上有介于原颜色与满覆盖墨色之间的过渡样本，不是二值锯齿。
    x, y = round(w/2-2.47*h/4), h//2
    assert any(ink(group.getpixel((i,y))) and 130 < group.getpixel((i,y))[0] < 251
               and group.getpixel((i,y)) != clean.getpixel((i,y)) for i in range(x-2,x+2))
    pix = perspective.load()
    oblique = sum(ink(pix[i,j]) for j in range(h//5, h-12) for i in range(w//3, 2*w//3))
    assert oblique > h*2, oblique
    print("outline_ok", "threshold_widths", widths, "oblique", oblique)


def check(v, captures):
    state = v.wait(lambda s: s["document"] is not None and s["rt"] and not s["loading"], timeout=120)
    doc = state["document"]
    nodes = {n["name"]: n["entity"] for n in v.call("transform_list")["nodes"]}

    def call(name, **args):
        return v.call(name, document=doc, **args)

    def select(name):
        call("entity_tree", select=nodes[name])
        v.call("viewer_panels", key="properties", open=False)

    def snap(tag):
        img = Image.open(io.BytesIO(base64.b64decode(v.tool("viewer_screenshot", ui=True)["data"]))).convert("RGB")
        if captures:
            img.save(captures / f"{tag}.png")
        return img

    def aim(eye=(0, 0, 4), target=(0, 0, 0)):
        call("camera_view", eye=eye, target=target, vertical_fov=math.degrees(2*math.atan(.5)))

    aim()
    call("viewer_render_mode", rt=False)
    clean = v.capture()
    select("assembly")
    group = snap("assembly")
    assert clean.tobytes() == v.capture().tobytes(), "选择不能修改场景截图"
    drag = call("transform_drag_begin", entities=[nodes["blocker"]])
    call("transform_drag_preview", session=drag["session"], offset=[1.7, 0, 0])
    exposed = snap("exposed")
    call("transform_drag_cancel", session=drag["session"])
    select("roof")
    single = snap("single")
    drag = call("transform_drag_begin", entities=[nodes["roof"]])
    for i in range(1, 9):
        result = call("transform_drag_preview", session=drag["session"], offset=[.05*i, 0, 0])
        assert result["updated"] == 1 and not result["rebuilt"], result
    moved = snap("drag")
    call("transform_drag_cancel", session=drag["session"])
    restored = snap("restored")
    select("assembly")
    aim((0, 0, 7))
    far = snap("far")
    select("cutout")
    aim((-4.4, 0, 2), (-4.4, 0, 0))
    cutout = snap("cutout")
    aim((4., 1.13, 2.45), (2.62, 0, 0))
    select("window")
    perspective = snap("perspective")
    aim()
    call("viewer_render_mode", rt=True)
    before = v.wait(lambda s: s["samples"] >= 128, timeout=120)["samples"]
    base = v.capture()
    select("assembly")
    traced = snap("traced")
    after = v.call("viewer_snapshot")["samples"]
    assert after == before and base.tobytes() == v.capture().tobytes(), (before, after)
    print("size", group.size, "samples", before, after)
    verify(group, single, moved, restored, far, perspective, traced, clean, cutout, exposed)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default="target/release/rayweft-view.exe")
    parser.add_argument("--captures", type=Path)
    args = parser.parse_args()
    if args.captures:
        args.captures.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        fixture(root)
        with Viewer(str(root / "scene.gltf"), exe=args.exe, timeout=210) as client:
            check(client, args.captures)
