"""真实窗口像素回归：局部坐标三维范围虚线框，以及被遮挡选区透出的橙色轮廓。

使用临时 USDA 场景和独立设置，需硬件光追与 Pillow。
运行：python tools/check_selection_visuals.py --exe target/release/rayweft-view.exe [--output 对照目录]

覆盖：
1. 层次模式进入组合后，斜视/旋转下的范围框是三维包围盒的 12 条虚线棱：
   与开关前逐像素差分、与纯截图无关，且不能是屏幕轴对齐矩形（内部有笔画、
   每条笔画都贴着投影后的三维棱、虚线而非实线、连通段数很多）。
2. 树按名称选中后方物体（前方物体不选）：部分遮挡与完全遮挡都能看到透出的
   橙色轮廓，遮挡部分明显比可见部分弱；轮廓只沿后方物体自身边界，不沿遮挡物
   边缘、不填充；纯截图里不出现选区描边和界面。
"""
import argparse
import base64
import io
import math
import os
import tempfile
from pathlib import Path

from PIL import Image

from viewer_client import Viewer

# 夹具沿用应用导出格式的 N 前缀，显示名用中文。
SCENE_ROOT = "场景"
SCOPE_GROUP = "范围组"
SCOPE_CHILD = "斜方箱"
PLATE = "前方挡板"
REAR_PARTIAL = "后方半挡方块"
REAR_FULL = "后方全挡方块"

# 网格的局部包围盒（G0 为 ±1 立方体，G1 为 ±1 平面方片）。
CUBE_BOUNDS = ((-1.0, -1.0, -1.0), (1.0, 1.0, 1.0))
QUAD_BOUNDS = ((-1.0, -1.0, 0.0), (1.0, 1.0, 0.0))


# ---------------------------------------------------------------- 矩阵工具

def mat_identity():
    return [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]


def mat_mul(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(4)) for j in range(4)] for i in range(4)]


def mat_translate(x, y, z):
    return [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z], [0.0, 0.0, 0.0, 1.0]]


def mat_scale(x, y, z):
    return [[x, 0.0, 0.0, 0.0], [0.0, y, 0.0, 0.0], [0.0, 0.0, z, 0.0], [0.0, 0.0, 0.0, 1.0]]


def mat_rot_x(deg):
    c, s = math.cos(math.radians(deg)), math.sin(math.radians(deg))
    return [[1.0, 0.0, 0.0, 0.0], [0.0, c, -s, 0.0], [0.0, s, c, 0.0], [0.0, 0.0, 0.0, 1.0]]


def mat_rot_y(deg):
    c, s = math.cos(math.radians(deg)), math.sin(math.radians(deg))
    return [[c, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]]


def mat_vec(m, p):
    x, y, z = p
    return [
        m[0][0] * x + m[0][1] * y + m[0][2] * z + m[0][3],
        m[1][0] * x + m[1][1] * y + m[1][2] * z + m[1][3],
        m[2][0] * x + m[2][1] * y + m[2][2] * z + m[2][3],
    ]


def from_cols(values):
    """glam Mat4::to_cols_array 是列主序。"""
    return [[values[c * 4 + r] for c in range(4)] for r in range(4)]


def box_corners(lo, hi):
    return [
        (hi[0] if i & 1 else lo[0], hi[1] if i & 2 else lo[1], hi[2] if i & 4 else lo[2])
        for i in range(8)
    ]


def aabb(points):
    lo = tuple(min(p[k] for p in points) for k in range(3))
    hi = tuple(max(p[k] for p in points) for k in range(3))
    return lo, hi


def box_edges():
    return [(i, i | bit) for i in range(8) for bit in (1, 2, 4) if not i & bit]


# ---------------------------------------------------------------- 临时 USDA 场景

def _usd_matrix(matrix):
    # USD 是行向量约定：平移在最后一行；应用侧矩阵是它的转置（列向量）。
    rows = [[matrix[c][r] for c in range(4)] for r in range(4)]
    return "(" + ", ".join("(" + ", ".join(f"{v:.9g}" for v in row) + ")" for row in rows) + ")"


def _points(values):
    return "[" + ", ".join("(" + ", ".join(f"{v:.9g}" for v in p) + ")" for p in values) + "]"


def _cube():
    faces = [
        ((0, 0, 1), [(-1, -1, 1), (1, -1, 1), (1, 1, 1), (-1, 1, 1)]),
        ((0, 0, -1), [(1, -1, -1), (-1, -1, -1), (-1, 1, -1), (1, 1, -1)]),
        ((1, 0, 0), [(1, -1, 1), (1, -1, -1), (1, 1, -1), (1, 1, 1)]),
        ((-1, 0, 0), [(-1, -1, -1), (-1, -1, 1), (-1, 1, 1), (-1, 1, -1)]),
        ((0, 1, 0), [(-1, 1, -1), (-1, 1, 1), (1, 1, 1), (1, 1, -1)]),
        ((0, -1, 0), [(-1, -1, -1), (1, -1, -1), (1, -1, 1), (-1, -1, 1)]),
    ]
    points, normals, indices = [], [], []
    for normal, corners in faces:
        base = len(points)
        points += corners
        normals += [normal] * 4
        indices += [base, base + 1, base + 2, base, base + 2, base + 3]
    return points, normals, indices


def _look():
    return """    def Scope "Looks"
    {
        def Material "M0" (
            displayName = "灰模"
        )
        {
            custom double rayweft:ao = 1
            custom double[] rayweft:base = [0.78, 0.78, 0.78, 1]
            custom double rayweft:coat = 0
            custom double rayweft:coat_rough = 0
            custom double rayweft:cutoff = 0
            custom double rayweft:degrees = 0
            custom bool rayweft:double = 0
            custom double[] rayweft:emission = [1, 1, 1]
            custom double rayweft:intensity = 0
            custom double rayweft:ior = 1
            custom double rayweft:metal = 0
            custom double rayweft:normal = 1
            custom double[] rayweft:offset = [0, 0]
            custom bool rayweft:planar = 0
            custom double[] rayweft:repeat = [1, 1]
            custom double rayweft:rough = 1
            custom double rayweft:spec = 0.5
            custom bool rayweft:thin = 0
            custom double rayweft:transmission = 0
        }
    }
"""


def _geometry(index, points, normals, indices):
    counts = ", ".join(["3"] * (len(indices) // 3))
    return (
        f'        def Xform "G{index}"\n'
        "        {\n"
        '            def Material "M0" (\n'
        "                references = </Model/Looks/M0>\n"
        "            )\n"
        "            {\n"
        "            }\n"
        '            def Mesh "Part0" (prepend apiSchemas = ["MaterialBindingAPI"])\n'
        "            {\n"
        "                bool doubleSided = 0\n"
        '                uniform token subdivisionScheme = "none"\n'
        f"                int[] faceVertexCounts = [{counts}]\n"
        f"                int[] faceVertexIndices = [{', '.join(str(i) for i in indices)}]\n"
        f"                rel material:binding = </Model/Geometry/G{index}/M0>\n"
        f"                normal3f[] normals = {_points(normals)} (\n"
        '                    interpolation = "vertex"\n'
        "                )\n"
        f"                point3f[] points = {_points(points)}\n"
        "            }\n"
        "        }\n"
    )


def _node(prim, name, matrix, geometry=None, children="", indent=8):
    pad = " " * indent
    text = (
        f'{pad}def Xform "{prim}" (displayName = "{name}")\n'
        f"{pad}{{\n"
        f"{pad}    matrix4d xformOp:transform = {_usd_matrix(matrix)}\n"
        f'{pad}    uniform token[] xformOpOrder = ["xformOp:transform"]\n'
    )
    if geometry is not None:
        text += (
            f'{pad}    def Xform "Shape" (\n'
            f"{pad}        instanceable = true\n"
            f"{pad}        references = </Model/Geometry/G{geometry}>\n"
            f"{pad}    )\n"
            f"{pad}    {{\n"
            f"{pad}    }}\n"
        )
    text += children
    text += f"{pad}}}\n"
    return text


def scene_text():
    """单根场景：根组「场景」下挂范围组（含斜方箱）与三块朝向相机的方片。"""
    cube_points, cube_normals, cube_indices = _cube()
    quad_points = [(-1, -1, 0), (1, -1, 0), (1, 1, 0), (-1, 1, 0)]
    quad_normals = [(0, 0, 1)] * 4
    quad_indices = [0, 1, 2, 0, 2, 3]

    group = mat_mul(mat_translate(-2.6, 0.0, 0.0), mat_rot_y(28.0))
    child = mat_mul(mat_rot_y(20.0), mat_mul(mat_rot_x(18.0), mat_scale(0.62, 0.46, 0.38)))
    plate = mat_mul(mat_translate(0.40, 0.0, 1.0), mat_scale(0.75, 0.75, 1.0))
    rear_partial = mat_mul(mat_translate(-0.35, 0.0, -1.0), mat_scale(0.70, 0.50, 1.0))
    rear_full = mat_mul(mat_translate(0.80, 0.0, -1.0), mat_scale(0.35, 0.35, 1.0))

    child_node = _node("N5", SCOPE_CHILD, child, geometry=0, indent=12)
    nodes = (
        _node("N1", SCOPE_GROUP, group, children=child_node)
        + _node("N2", PLATE, plate, geometry=1)
        + _node("N3", REAR_PARTIAL, rear_partial, geometry=1)
        + _node("N4", REAR_FULL, rear_full, geometry=1)
    )
    root = _node("N0", SCENE_ROOT, mat_identity(), children=nodes)
    return (
        "#usda 1.0\n(\n    defaultPrim = \"Model\"\n    metersPerUnit = 1\n    upAxis = \"Y\"\n)\n\n"
        'def Xform "Model"\n{\n'
        + _look()
        + '    def Scope "Geometry"\n    {\n        token visibility = "invisible"\n'
        + _geometry(0, cube_points, cube_normals, cube_indices)
        + _geometry(1, quad_points, quad_normals, quad_indices)
        + "    }\n"
        + '    def Scope "Nodes"\n    {\n'
        + root
        + "    }\n"
        + "}\n"
    )


# ---------------------------------------------------------------- 投影与像素

class Projector:
    """按 camera_view 返回的位姿、垂直视角与窗口物理尺寸复现透视投影。"""

    def __init__(self, view, size):
        self.eye = list(view["eye"])
        self.size = size
        x, y, z, w = view["orientation"]
        self.r = [
            [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
            [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
            [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)],
        ]
        self.focal = 0.5 * size[1] / math.tan(math.radians(view["vertical_fov"]) / 2.0)

    def project(self, point):
        d = [point[i] - self.eye[i] for i in range(3)]
        cam = [sum(self.r[i][j] * d[i] for i in range(3)) for j in range(3)]
        depth = -cam[2]
        assert depth > 1e-6, point
        return (
            self.size[0] / 2 + cam[0] / depth * self.focal,
            self.size[1] / 2 - cam[1] / depth * self.focal,
        )


def orange_chroma(r, g, b):
    """橙色描边的色度（r-b）；非橙色返回 0。可见部分强、遮挡部分弱但仍是橙色。"""
    if r - b >= 55 and r - g >= 15 and g - b >= 8 and r >= 90:
        return r - b
    return 0


def orange_pixels(image, region):
    pixels = image.load()
    x0, y0, x1, y1 = region
    return {
        (x, y): chroma
        for y in range(y0, y1) for x in range(x0, x1)
        if (chroma := orange_chroma(*pixels[x, y]))
    }


def frame_mask(on, off):
    """范围框开关前后的绿色增量像素（线性墨色写进 sRGB，绿通道相对提升）。"""
    assert on.size == off.size
    w, h = on.size
    a, b = on.tobytes(), off.tobytes()
    mask = set()
    for i in range(0, w * h * 3, 3):
        dr = a[i] - b[i]
        dg = a[i + 1] - b[i + 1]
        db = a[i + 2] - b[i + 2]
        if max(abs(dr), abs(dg), abs(db)) >= 8 and dg - dr >= 6 and dg - db >= 2:
            p = i // 3
            mask.add((p % w, p // w))
    return mask


def seg_dist(px, py, a, b):
    ax, ay = a
    bx, by = b
    dx, dy = bx - ax, by - ay
    length2 = dx * dx + dy * dy
    t = 0.0 if length2 == 0.0 else max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / length2))
    return math.hypot(px - (ax + t * dx), py - (ay + t * dy))


def rect_segments(rect):
    x0, y0, x1, y1 = rect
    return [((x0, y0), (x1, y0)), ((x1, y0), (x1, y1)), ((x1, y1), (x0, y1)), ((x0, y1), (x0, y0))]


def rect_of(projector, points):
    projected = [projector.project(p) for p in points]
    xs = [p[0] for p in projected]
    ys = [p[1] for p in projected]
    return (min(xs), min(ys), max(xs), max(ys))


def components(points):
    remaining = set(points)
    count = 0
    while remaining:
        stack = [remaining.pop()]
        count += 1
        while stack:
            x, y = stack.pop()
            for dx in (-1, 0, 1):
                for dy in (-1, 0, 1):
                    if dx or dy:
                        p = (x + dx, y + dy)
                        if p in remaining:
                            remaining.remove(p)
                            stack.append(p)
    return count


def mask_image(size, points, color=(255, 255, 255)):
    image = Image.new("RGB", size, (0, 0, 0))
    px = image.load()
    for x, y in points:
        px[x, y] = color
    return image


# ---------------------------------------------------------------- 场景查询

class Scene:
    def __init__(self, viewer, doc):
        self.viewer = viewer
        self.doc = doc

    def call(self, name, **args):
        return self.viewer.call(name, document=self.doc, **args)

    def scope(self, action=None):
        return self.call("selection_scope", action=action)

    def ui(self):
        data = self.viewer.tool("viewer_screenshot", ui=True)["data"]
        return Image.open(io.BytesIO(base64.b64decode(data))).convert("RGB")

    def rows(self):
        return {row["entity"]: row for row in self.viewer.call("transform_list")["nodes"]}

    def named(self, name):
        matches = [n for n in self.call("entity_tree", search=name)["nodes"] if n["name"] == name]
        assert len(matches) == 1, (name, matches)
        return matches[0]["entity"]

    def select(self, name):
        """树按名称定位并选中；属性窗会自动打开，立即关掉以免手柄盖住像素。"""
        entity = self.named(name)
        picked = self.call("entity_tree", select=entity)
        assert picked["selected"] == entity, picked
        self.viewer.call("viewer_panels", key="properties", open=False)
        return entity


def global_matrix(rows, entity):
    row = rows[entity]
    local = from_cols(row["local_matrix"])
    if row["parent"] is None:
        return local
    return mat_mul(global_matrix(rows, row["parent"]), local)


def expected_scope_corners(rows, group, child):
    """范围框是组局部坐标里的 AABB：子网格局部盒经相对变换后取包围盒，再由组世界矩阵投影。"""
    group_global = global_matrix(rows, group)
    assert rows[child]["parent"] == group
    relative = from_cols(rows[child]["local_matrix"])
    local_points = [mat_vec(relative, p) for p in box_corners(*CUBE_BOUNDS)]
    lo, hi = aabb(local_points)
    return [mat_vec(group_global, p) for p in box_corners(lo, hi)]


# ---------------------------------------------------------------- 检查

def check_frame(scene, viewer, projector, output):
    """层次模式范围框：斜视、旋转下是三维虚线盒，与 2D 矩形可区分。"""
    assert scene.scope({"mode": "hierarchical"})["mode"] == "hierarchical"
    state = scene.scope({"setting": {"fade": False}})
    assert state["settings_error"] is None and state["options"]["show_frame"] is True, state
    assert state["options"]["fade"] is False, state
    pure_before = viewer.capture()

    root = scene.named(SCENE_ROOT)
    group = scene.named(SCOPE_GROUP)
    child = scene.named(SCOPE_CHILD)
    assert scene.scope({"enter": {"entity": root}})["path"] == [root]
    info = scene.scope({"enter": {"entity": group}})
    assert info["path"] == [root, group] and info["options"]["show_frame"] is True, info

    pure = viewer.capture()
    assert pure.tobytes() == pure_before.tobytes(), "进入范围不能改纯图"
    ui_on = scene.ui()
    assert viewer.capture().tobytes() == pure.tobytes(), "范围框不能写进纯图"

    off = scene.scope({"setting": {"show_frame": False}})
    assert off["settings_error"] is None and off["options"]["show_frame"] is False, off
    assert all(off[k] == info[k] for k in ("mode", "path", "selected", "members", "revision")), off
    ui_off = scene.ui()
    assert viewer.capture().tobytes() == pure.tobytes(), "关闭范围框也不能改纯图"
    mask = frame_mask(ui_on, ui_off)
    assert len(mask) >= 300, len(mask)

    def assert_three_dimensional(mask, rows, label):
        corners = expected_scope_corners(rows, group, child)
        projected = [projector.project(p) for p in corners]
        segments = [(projected[a], projected[b]) for a, b in box_edges()]
        # 每个描边像素都必须贴着投影后的三维棱，而不是屏幕轴对齐矩形的外框。
        far = max(
            min(seg_dist(x + 0.5, y + 0.5, a, b) for a, b in segments) for x, y in mask
        )
        assert far <= 4.0, (label, "描边离开三维棱", far)
        # 12 条棱都要有笔画，且沿棱是虚线（有间隙）而不是实线。
        fractions = []
        for a, b in segments:
            length = math.hypot(b[0] - a[0], b[1] - a[1])
            steps = max(4, int(length * 2))
            hits = 0
            for k in range(steps + 1):
                t = k / steps
                x = a[0] + (b[0] - a[0]) * t
                y = a[1] + (b[1] - a[1]) * t
                # 在包含采样点的像素里查笔画。3×3 邻域会膨胀短划、填平斜线的间隙。
                if (math.floor(x), math.floor(y)) in mask:
                    hits += 1
            fractions.append(hits / (steps + 1))
        assert all(f >= 0.15 for f in fractions), (label, "有棱完全没画", fractions)
        assert all(f <= 0.94 for f in fractions), (label, "棱画成了实线", fractions)
        assert sum(f < 0.86 for f in fractions) >= 10, (label, "虚线太少", fractions)
        # 不是 2D 矩形：三维盒的投影有大量笔画在屏幕外框内部。
        xs = [p[0] for p in projected]
        ys = [p[1] for p in projected]
        x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
        interior = sum(
            1 for x, y in mask if x0 + 16 < x < x1 - 16 and y0 + 16 < y < y1 - 16
        )
        assert interior >= 0.15 * len(mask), (label, "像轴对齐矩形", interior, len(mask))
        # 虚线把描边切成很多段。
        count = components(mask)
        assert count >= 24, (label, "连通段太少", count)
        print("范围框" + label, "像素", len(mask), "段", count,
              "沿棱覆盖", [round(f, 2) for f in fractions], flush=True)
        return projected

    projected = assert_three_dimensional(mask, scene.rows(), "斜视")
    if output is not None:
        ui_on.save(output / "1-斜视-范围框开.png")
        ui_off.save(output / "1-斜视-范围框关.png")
        mask_image(ui_on.size, mask).save(output / "1-斜视-范围框差分.png")

    # 重新打开必须复现同一组像素。
    on = scene.scope({"setting": {"show_frame": True}})
    assert on["options"]["show_frame"] is True, on
    reopened = frame_mask(scene.ui(), ui_off)
    assert reopened == mask, ("范围框开关不稳定", len(mask ^ reopened), sorted(mask ^ reopened)[:8])

    # 旋转组合：范围框跟随局部包围盒一起转，仍是三维虚线盒。
    posed = scene.call("transform_pose", entity=group, edit={"rotate_deg": [0.0, 35.0, 0.0]})
    assert posed["updated"] == 1, posed
    ui_rot_on = scene.ui()
    pure_rot = viewer.capture()
    scene.scope({"setting": {"show_frame": False}})
    ui_rot_off = scene.ui()
    assert viewer.capture().tobytes() == pure_rot.tobytes(), "旋转后纯图也不带范围框"
    mask_rot = frame_mask(ui_rot_on, ui_rot_off)
    assert len(mask_rot) >= 300 and mask_rot != mask, (len(mask_rot), len(mask & mask_rot))
    projected_rot = assert_three_dimensional(mask_rot, scene.rows(), "旋转")
    assert any(math.hypot(a[0] - b[0], a[1] - b[1]) > 20 for a, b in zip(projected, projected_rot)), "旋转后范围框没动"
    if output is not None:
        ui_rot_on.save(output / "1-旋转-范围框开.png")
        ui_rot_off.save(output / "1-旋转-范围框关.png")
        mask_image(ui_rot_on.size, mask_rot).save(output / "1-旋转-范围框差分.png")

    scene.scope({"setting": {"show_frame": True}})
    assert scene.scope({"leave": {"depth": 0}})["path"] == [], "退出范围"


def check_occlusion(scene, viewer, projector, output):
    """树选中后方物体：部分与完全遮挡都透出弱橙线，且不沿遮挡物边缘、不填充。"""
    scene.scope({"setting": {"show_frame": False}})
    state = scene.scope({"setting": {"fade": False}})
    assert state["options"]["show_frame"] is False and state["options"]["fade"] is False, state
    scene.scope("clear")

    ui_none = scene.ui()
    pure = viewer.capture()
    assert ui_none.size == pure.size

    plate = scene.named(PLATE)
    rear_partial = scene.select(REAR_PARTIAL)
    info = scene.scope()
    assert info["selected"] == rear_partial and info["members"] == [rear_partial], info
    assert plate not in info["members"] and info["selected"] != plate, "前方物体不应被选中"

    rows = scene.rows()

    def node_rect(entity, bounds):
        matrix = global_matrix(rows, entity)
        return rect_of(projector, [mat_vec(matrix, p) for p in box_corners(*bounds)])

    plate_rect = node_rect(plate, QUAD_BOUNDS)
    partial_rect = node_rect(rear_partial, QUAD_BOUNDS)
    full_rect = node_rect(scene.named(REAR_FULL), QUAD_BOUNDS)

    def pick(point):
        pixel = projector.project(point)
        hit = scene.call("transform_pick", pixel=[pixel[0], pixel[1]])["hit"]
        return None if hit is None else hit["entity"]

    assert pick((0.40, 0.0, 1.0)) == plate, "前方挡板应挡住中心"
    assert pick((-0.90, 0.0, -1.0)) == rear_partial, "后方半挡方块应有露出部分"
    assert pick((0.80, 0.0, -1.0)) == plate, "后方全挡方块应完全被挡"

    ui_partial = scene.ui()
    assert viewer.capture().tobytes() == pure.tobytes(), "选区描边不能写进纯图"

    rear_full = scene.select(REAR_FULL)
    info = scene.scope()
    assert info["selected"] == rear_full and info["members"] == [rear_full], info
    assert plate not in info["members"], "前方物体不应被选中"
    ui_full = scene.ui()
    assert viewer.capture().tobytes() == pure.tobytes(), "纯图不应随选区变化"

    scene.scope("clear")
    assert viewer.capture().tobytes() == pure.tobytes(), "清除选区后纯图仍相同"

    # 整块比较未选图：不只排除橙色假边，也排除任意颜色的填充、前景变暗。
    rects = (plate_rect, partial_rect, full_rect)
    region = (
        max(0, math.floor(min(r[0] for r in rects)) - 12),
        max(0, math.floor(min(r[1] for r in rects)) - 12),
        min(pure.width, math.ceil(max(r[2] for r in rects)) + 12),
        min(pure.height, math.ceil(max(r[3] for r in rects)) + 12),
    )
    assert not orange_pixels(pure, region), "纯图不应出现橙色描边"
    assert not orange_pixels(ui_none, region), "未选中时不应有描边"

    def outline_only(image, rect, label):
        segments = rect_segments(rect)
        pixels = orange_pixels(image, region)
        assert pixels, (label, "没有描边")
        before, after = ui_none.load(), image.load()
        x0, y0, x1, y1 = region
        for y in range(y0, y1):
            for x in range(x0, x1):
                if before[x, y] != after[x, y]:
                    distance = min(seg_dist(x + 0.5, y + 0.5, a, b) for a, b in segments)
                    assert distance <= 4.5, (label, "后方物体轮廓以外出现变化", x, y, distance)
        for a, b in segments:
            count = sum(seg_dist(x + 0.5, y + 0.5, a, b) <= 3.0 for x, y in pixels)
            assert count >= 8, (label, "轮廓缺边", a, b, count)
        return pixels

    # 部分遮挡：同一条后方轮廓在露出部分更亮，被挡部分更淡。
    pixels_partial = outline_only(ui_partial, partial_rect, "部分遮挡")
    px0, py0, px1, py1 = plate_rect

    def hidden_by_plate(x, y):
        return px0 + 6 <= x <= px1 - 6 and py0 + 6 <= y <= py1 - 6

    def exposed(x, y):
        return x <= px0 - 6 or x >= px1 + 6 or y <= py0 - 6 or y >= py1 + 6

    visible = [c for (x, y), c in pixels_partial.items() if exposed(x + 0.5, y + 0.5)]
    hidden = [c for (x, y), c in pixels_partial.items() if hidden_by_plate(x + 0.5, y + 0.5)]
    assert len(visible) >= 80 and len(hidden) >= 80, (len(visible), len(hidden))
    strong, weak = max(visible), max(hidden)
    assert strong >= 170, ("露出部分不够橙", strong)
    assert 60 <= weak <= 165, ("遮挡部分不是稍弱橙色", weak)
    assert strong - weak >= 30, ("遮挡部分没有变弱", strong, weak)
    print("部分遮挡：露出", len(visible), "强度", strong, "被挡", len(hidden), "强度", weak, flush=True)

    # 完全遮挡：只有弱橙轮廓，不能出现强橙。
    pixels_full = outline_only(ui_full, full_rect, "完全遮挡")
    assert len(pixels_full) >= 120, len(pixels_full)
    chromas = pixels_full.values()
    assert 60 <= max(chromas) <= 165, ("完全遮挡应为弱橙", max(chromas))
    print("完全遮挡：像素", len(pixels_full), "最大强度", max(chromas), flush=True)

    if output is not None:
        ui_none.save(output / "2-遮挡-未选.png")
        ui_partial.save(output / "2-遮挡-部分.png")
        ui_full.save(output / "2-遮挡-完全.png")
        mask_image(ui_none.size, pixels_partial).save(output / "2-遮挡-部分-橙色像素.png")
        mask_image(ui_none.size, pixels_full).save(output / "2-遮挡-完全-橙色像素.png")
        pure.save(output / "2-遮挡-纯图.png")


def check(viewer, output):
    # 后台设备初始化会在状态区绘制动态进度；待它完成再做全帧差分。
    state = viewer.wait(lambda s: s["document"] is not None and s["panel"] is not None
                        and s["rt"] and not s["loading"], timeout=120)
    doc = state["document"]
    scene = Scene(viewer, doc)

    viewer.call("viewer_status_overlay", enabled=False)
    assert scene.call("viewer_render_mode", rt=False)["rt"] is False
    assert scene.scope()["settings_error"] is None

    frame_view = scene.call(
        "camera_view",
        eye=[-2.6 + 2.0, 1.4, 3.0],
        target=[-2.6, 0.0, 0.0],
        focal_mm=24,
    )["view"]
    size = viewer.capture().size
    check_frame(scene, viewer, Projector(frame_view, size), output)

    occlusion_view = scene.call(
        "camera_view",
        eye=[0.0, 0.45, 4.0],
        target=[0.0, 0.45, 0.0],
        focal_mm=24,
    )["view"]
    check_occlusion(scene, viewer, Projector(occlusion_view, size), output)
    print("三维范围虚线框与遮挡透出轮廓通过", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=Path("target/release/rayweft-view.exe"))
    parser.add_argument("--output", type=Path, default=None)
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    if args.output is not None:
        args.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="selection-visuals-") as directory:
        folder = Path(directory).resolve()
        os.environ["RAYWEFT_SETTINGS_DIR"] = str(folder)
        path = folder / "selection-visuals.usda"
        path.write_text(scene_text(), encoding="utf-8")
        with Viewer(path, exe=exe, timeout=180) as viewer:
            check(viewer, args.output)


if __name__ == "__main__":
    main()
