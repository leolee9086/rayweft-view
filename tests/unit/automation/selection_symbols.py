"""从同一个选区测量透视裁切、孔阵细节和七视图线段。仓库根目录 PYTHONPATH=tools。"""
import argparse
import base64
import io
import json
import math
import struct
import time
from pathlib import Path
from xml.etree import ElementTree as ET

import numpy as np
from PIL import Image
from selection_outline import quad
from viewer_client import Viewer


def specimen(root):
    # 局部坐标以 1/128 m 为格，宽 480 格；图纸上的 1 单位约等于一格。
    # 每个孔只用四个梯形，孔间共享整边。不能把 T 接点或三角线当作细节。
    faces = []
    for j in range(48):
        for i in range(80):
            x, y = (i-40)*6, (j-24)*6
            rim = quad(x, y, x+6, y+6)
            if 5 <= i < 41 and 5 <= j < 43:
                r = 1 if j < 24 else 2
            elif (i, j) in [(52, 31), (62, 17)]:
                r = 1
            else:
                faces.append(rim)
                continue
            hole = quad(x+3-r, y+3-r, x+3+r, y+3+r)
            faces.extend([rim[k-1], rim[k], hole[k], hole[k-1]] for k in range(4))
    # 三个干净面上的独立凸片，右侧一条长硬折棱。
    for x, y, r in [(72, 76, 1), (134, 37, 2), (90, -80, 5)]:
        faces.append(quad(x-r, y-r, x+r, y+r, 5))
    faces.extend([[(166, -110, 0), (186, -110, 22), (186, 110, 22), (166, 110, 0)],
                  [(186, -110, 22), (206, -110, 0), (206, 110, 0), (186, 110, 22)]])
    points = [p for f in faces for p in (f[0], f[1], f[2], f[0], f[2], f[3])]
    data = b"".join(struct.pack("<3f", *(v/128 for v in p)) for p in points)
    (root / "plate.bin").write_bytes(data)
    scene = dict(asset={"version": "2.0"}, scene=0, scenes=[dict(nodes=[0])],
                 nodes=[dict(name="plate", mesh=0)],
                 meshes=[dict(primitives=[dict(material=0, attributes=dict(POSITION=0))])],
                 accessors=[dict(bufferView=0, componentType=5126, type="VEC3", count=len(points),
                                 min=[-240/128, -144/128, 0], max=[240/128, 144/128, 22/128])],
                 bufferViews=[dict(buffer=0, byteLength=len(data))],
                 buffers=[dict(uri="plate.bin", byteLength=len(data))],
                 materials=[dict(doubleSided=True, pbrMetallicRoughness=dict(
                     baseColorFactor=[.28, .28, .28, 1], metallicFactor=0, roughnessFactor=.65))])
    path = root / "plate.gltf"
    path.write_text(json.dumps(scene), encoding="utf8")
    return path


def ink(img):
    r, g, b = np.asarray(img, dtype=np.int16).transpose(2, 0, 1)
    return (r-b > 55) & (r-g > 18) & (g-b > 12)


def read_lines(path):
    root = ET.parse(path).getroot()
    return {g.get("id"): np.array([[float(v[1:] if v.startswith(("M", "L")) else v)
                                   for v in p.get("d").split()] for p in g.findall("{*}path")]).reshape(-1, 4)
            for g in root.findall("{*}g")}


def check_symbols(lines):
    # 占满框宽 480 单位的正交图，独立重建几何。少一个角、隔一列删孔或多画
    # 一条三角线都不合格，不能只看总线数。先把背面镜像回正面再检查。
    assert set(lines) == {"front", "back", "left", "right", "top", "bottom", "iso"}
    assert all(np.isfinite(a).all() and len(a) for a in lines.values())

    def edges(view):
        sign = -1 if view == "back" else 1
        a = lines[view] * [sign, -1, sign, -1]
        result = {tuple(sorted(((x, y), (u, v)))) for x, y, u, v in a}
        assert len(result) == len(a), (view, "重复线段")
        return result

    def box(x, y, w, h):
        p = [(x-w, y-h), (x+w, y-h), (x+w, y+h), (x-w, y+h)]
        return {tuple(sorted((p[i-1], p[i]))) for i in range(4)}

    front, back = edges("front"), edges("back")
    for ring in [box(0, 0, 240, 144), box(75, 45, 1, 1), box(135, -39, 1, 1)]:
        assert ring <= front and ring <= back, ring
    assert box(186, 0, 20, 110) <= front
    ridge = ((186, -110), (186, 110))
    assert ridge in front and ridge not in back
    for x, y, r in [(72, 76, 1), (134, 37, 2), (90, -80, 5)]:
        ring = box(x, y, r, r)
        assert ring <= front and not ring & back, ring

    omitted = 0
    for y in range(-111, 112, 6):
        for x in range(-207, 4, 6):
            r = 1 if y < 0 else 2
            ring = box(x, y, r, r)
            hits = len(ring & front)
            assert hits in (0, 4) and (ring & front) == (ring & back), (x, y, hits)
            if not hits:
                assert r == 1 and x not in (-207, 3) and y != -111, (x, y)
                omitted += 1
    # 外框四边、折片五线、五个独立件各四边；板内只省去拥挤的小孔。
    assert omitted == 34 * 18, omitted
    assert len(front) == 4 + 5 + 5*4 + 4*(36*38-omitted)


def check_front(mask, distance, level):
    # 已知竖向视场 2 atan(1/2)，焦距等于图高。直接从世界坐标算像素，
    # 不用被测程序输出的包围盒或拟合出的橙色矩形给它自己打分。
    h, w = mask.shape

    def px(x, y, z=0):
        s = h / (128*distance-z)
        return round(w/2+x*s), round(h/2-y*s)

    def vertical(x, y, z=0):
        u, top = px(x, y, z)
        _, bottom = px(x, -y, z)
        assert mask[top:bottom, u-2:u+2].any(axis=1).all(), (distance, x)

    for x in (-240, 240):
        vertical(x, 144)
    for y in (-144, 144):
        left, row = px(-240, y)
        right, _ = px(240, y)
        assert mask[row-2:row+2, left:right].any(axis=0).all(), (distance, y)
    vertical(186, 106, 22)
    for x, y, r, z in [(75, 45, 1, 0), (135, -39, 1, 0), (72, 76, 1, 5),
                       (134, 37, 2, 5), (90, -80, 5, 5)]:
        for dx, dy in ((0, r), (0, -r), (r, 0), (-r, 0)):
            u, v = px(x+dx, y+dy, z)
            assert mask[v-2:v+2, u-2:u+2].any(), (distance, x, y, dx, dy)

    def density(x0, y0, x1, y1):
        left, top = px(x0, y1)
        right, bottom = px(x1, y0)
        return float(mask[top:bottom, left:right].mean())

    # 分开检查中央和带边角的整片。只查中央会放过一圈发亮的假轮廓；
    # 只查总数会放过用小孔顶替大孔。中景下半片与上半片之间留一孔间距。
    large = density(-200, 10, -5, 100)
    small = density(-200, -100, -5, -10)
    outer = density(-216, -120, 12, -9 if level == 8 else 120)
    print("front", level, int(mask.sum()), "fill", *(round(v, 4) for v in (large, small, outer)), flush=True)
    if level == 4:
        assert .25 < large < .65 and .20 < small < .48, (large, small)
    elif level == 8:
        assert .30 < large < .86 and small < .02 and outer < .01, (large, small, outer)
    else:
        assert outer < .002, (large, small, outer)


def check(v, folder):
    state = v.wait(lambda s: s["document"] is not None and s["rt"] and not s["loading"], timeout=120)
    doc = state["document"]
    node = next(n for n in v.call("transform_list")["nodes"] if n["name"] == "plate")
    v.call("entity_tree", document=doc, select=node["entity"])
    v.call("viewer_panels", key="properties", open=False)

    def snap(tag):
        pic = Image.open(io.BytesIO(base64.b64decode(v.tool("viewer_screenshot", ui=True)["data"]))).convert("RGB")
        pic.save(folder / f"{tag}.png")
        return ink(pic)

    # 同一眼位、方向、焦距。只让导航枢轴穿越前后，倾斜的板两端相距约两米。
    pose = v.call("camera_view", document=doc, eye=[-2.4, -.72, 3.8], target=[0, 0, 0],
                  vertical_fov=45)["view"]
    for mode in ("trace", "raster"):
        if mode == "raster":
            v.call("viewer_render_mode", document=doc, rt=False)
        masks = []
        for index, dist in enumerate([4.6, 7.8, 12., .25]):
            view = dict(pose, orbit_distance=dist)
            actual = v.call("camera_view", document=doc, **view)["view"]
            for key in view:
                assert np.allclose(actual[key], view[key], atol=1e-5), (actual, view)
            if mode == "trace":
                v.wait(lambda s: s["samples"] >= 8, timeout=120)
            mask = snap(f"{mode}{index}")
            masks.append(mask)
        changed = [int((m ^ masks[0]).sum()) for m in masks]
        counts = [int(m.sum()) for m in masks]
        print(mode, masks[0].shape, "ink", counts, "xor", changed, flush=True)
        # 轨道距离不是近平面；固定眼位时不能出现截断。光追的有限采样
        # 会改变边缘的底色，允许极少数过阈值的像素；光栅必须完全一致。
        assert min(counts) > masks[0].shape[0]*2, (mode, counts)
        limit = 0 if mode == "raster" else .015*counts[0]
        assert max(changed) <= limit, (mode, changed, limit)

    # 覆盖八种工作组相位。只比较 z=0 的孔阵；凸片和屋脊本来就有视差。
    # 同时移动眼位和目标点，保持朝向，绝不能因先前的工作窗残值产生边界。
    h, w = masks[0].shape
    fov = math.degrees(2*math.atan(.5))
    # 根据实际图高补偿高分屏，令正视孔距和物理笔宽保持相同的比例。
    for level in (4, 8, 16):
        distance = level*h/720
        v.call("camera_view", document=doc, eye=[0, 0, distance], target=[0, 0, 0], vertical_fov=fov)
        mask = snap(f"front{level}")
        check_front(mask, distance, level)
        if level != 8:
            continue
        scale = h/(128*distance)
        x = slice(round(w/2-216*scale), round(w/2+12*scale))
        y = slice(round(h/2-120*scale), round(h/2+120*scale))
        changes = []
        for dx in range(1, 8):
            dy = dx*3 % 8
            u, v0 = -dx*distance/h, dy*distance/h
            v.call("camera_view", document=doc, eye=[u, v0, distance], target=[u, v0, 0], vertical_fov=fov)
            moved = np.roll(snap(f"shift{dx}"), (-dy, -dx), (0, 1))
            changes.append(int((moved[y, x] ^ mask[y, x]).sum()))
        print("shift xor", changes, flush=True)
        assert max(changes) == 0, changes
    path = folder / "plate.svg"
    start = time.perf_counter()
    report = v.call("viewer_export_selection_svg", document=doc, path=str(path))
    elapsed = time.perf_counter() - start
    lines = read_lines(path)
    assert len(lines) == 7 and sum(map(len, lines.values())) == report["segments"]
    check_symbols(lines)
    print("svg", report["triangles"], report["segments"], round(elapsed, 3),
          {k: len(a) for k, a in lines.items()}, flush=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--exe", default="target/release/rayweft-view.exe")
    cli.add_argument("--captures", type=Path, required=True)
    args = cli.parse_args()
    dest = args.captures.resolve()
    dest.mkdir(parents=True)
    with Viewer(str(specimen(dest)), exe=args.exe, timeout=240) as client:
        check(client, dest)
