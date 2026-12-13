"""仅作离线交叉验证：Blender -b -t 8 --factory-startup --python-exit-code 1 -P tools/cycles-office.py -- ASSET OUTPUT。
直接读本地 RWAS0001 共享几何，不写中间模型。Cycles 采用自身 Principled 和玻璃 BSDF，不是逐项等价真值。
"""

import argparse
import json
import struct
import sys
import tempfile
from pathlib import Path

import bpy
import numpy as np
from mathutils import Matrix, Vector


def parse(path):
    raw = path.read_bytes()
    if not raw.startswith(b"RWAS0001"):
        raise ValueError("需要原生资产缓存")
    at = 8

    def take(fmt):
        nonlocal at
        values = struct.unpack_from("<" + fmt, raw, at)
        at += struct.calcsize("<" + fmt)
        return values

    def blob():
        nonlocal at
        (n,) = take("Q")
        at += n
        return raw[at - n : at]

    h = json.loads(blob())
    meshes = []
    for _ in range(h["meshes"]):
        parts = []
        for _ in range(take("I")[0]):
            m, n, k = take("III")
            p = np.frombuffer(raw, "<f4", n * 8, at)
            at += 32 * n
            t = np.frombuffer(raw, "<u4", k, at)
            at += 4 * k
            parts.append(
                (
                    m,
                    p[: n * 3].reshape(-1, 3),
                    p[3 * n : 6 * n].reshape(-1, 3),
                    p[6 * n :].reshape(-1, 2),
                    t.reshape(-1, 3),
                )
            )
        meshes.append(parts)
    images = [blob() for _ in range(h["images"])]
    if at != len(raw):
        raise ValueError("资产长度不符")
    return h, meshes, images


def material(m, images, surface):
    mat = bpy.data.materials.new(m["name"])
    mat.use_nodes = True
    tree = mat.node_tree
    bsdf = tree.nodes.get("Principled BSDF")
    if surface is not None:
        if surface["thin"] or not surface["double"]:
            raise ValueError("参考实现暂不支持薄片或单面覆盖")
        m = {**m, "color": surface["base"]}
        bsdf.inputs["Metallic"].default_value = surface["metal"]
        bsdf.inputs["IOR"].default_value = surface["ior"]
        bsdf.inputs["Transmission Weight"].default_value = surface["transmission"]
    if (
        surface
        and surface["transmission"] == 1
        and surface["metal"] == 0
        and m.get("image") is None
        and m["color"][3] == 1
    ):
        glass_node = tree.nodes.new("ShaderNodeBsdfGlass")
        glass_node.inputs["IOR"].default_value = surface["ior"]
        glass_node.inputs["Color"].default_value = (*surface["base"][:3], 1.0)
        glass_node.inputs["Roughness"].default_value = surface["rough"]
        tree.links.new(
            glass_node.outputs[0], tree.nodes.get("Material Output").inputs[0]
        )
        return mat
    bsdf.inputs["Roughness"].default_value = surface["rough"] if surface else 0.8
    bsdf.inputs["Base Color"].default_value = (*m["color"][:3], 1.0)
    bsdf.inputs["Alpha"].default_value = m["color"][3]
    if m.get("image") is not None:
        tex = tree.nodes.new("ShaderNodeTexImage")
        tex.image = images[m["image"]]
        mul = tree.nodes.new("ShaderNodeMixRGB")
        mul.blend_type = "MULTIPLY"
        mul.inputs[0].default_value = 1.0
        mul.inputs[1].default_value = (*m["color"][:3], 1.0)
        tree.links.new(tex.outputs[0], mul.inputs[2])
        tree.links.new(mul.outputs[0], bsdf.inputs["Base Color"])
        if m.get("cutoff") is not None:
            cut = tree.nodes.new("ShaderNodeMath")
            cut.operation = "GREATER_THAN"
            cut.inputs[1].default_value = m["cutoff"]
            tree.links.new(tex.outputs["Alpha"], cut.inputs[0])
            tree.links.new(cut.outputs[0], bsdf.inputs["Alpha"])
    return mat


def geometry(parts, mats):
    mesh = bpy.data.meshes.new("instance")
    verts = []
    faces = []
    uv = []
    ids = []
    normals = []
    offset = 0
    for j, (mid, pos, norm, tex, tri) in enumerate(parts):
        verts.append(pos)
        normals.append(norm)
        faces.append(tri + offset)
        uv.append(tex[tri.flatten()])
        offset += len(pos)
        ids.extend([j] * len(tri))
        mesh.materials.append(mats[mid])
    mesh.from_pydata(np.concatenate(verts).tolist(), [], np.concatenate(faces).tolist())
    mesh.update()
    mesh.polygons.foreach_set("material_index", np.array(ids, dtype=np.int32))
    mesh.polygons.foreach_set("use_smooth", np.ones(len(ids), dtype=bool))
    mesh.normals_split_custom_set_from_vertices(np.concatenate(normals).tolist())
    uv = np.concatenate(uv)
    uv[:, 1] = 1.0 - uv[:, 1]
    mesh.uv_layers.new().data.foreach_set("uv", uv.flatten())
    return mesh


def run(args):
    args.output.mkdir(parents=True, exist_ok=False)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    h, parts, pngs = parse(args.asset)
    surfaces = {}
    for item in args.surfaces:
        mid = item["id"]
        if (
            mid < 0
            or mid in surfaces
            or h["materials"][mid]["name"] != item["expected_name"]
        ):
            raise ValueError("材质身份不符或重复")
        surfaces[mid] = item
    with tempfile.TemporaryDirectory() as tmp:
        images = []
        for i, data in enumerate(pngs):
            path = Path(tmp) / f"{i}.png"
            path.write_bytes(data)
            im = bpy.data.images.load(str(path))
            im.pack()
            images.append(im)
    mats = [material(m, images, surfaces.get(i)) for i, m in enumerate(h["materials"])]
    meshes = [geometry(p, mats) for p in parts]
    # 全场景仍在原 Y 向上坐标内；相机 -Z 朝向目标、局部 Y 对齐重力反方向。
    parents = {0: Matrix.Identity(4)}
    for j, node in enumerate(h["nodes"]):
        world = parents[j] @ Matrix(np.array(node["matrix"]).reshape(4, 4).T.tolist())
        for child in node.get("children") or []:
            parents[child] = world
        if "mesh" in node:
            obj = bpy.data.objects.new("mesh", meshes[node["mesh"]])
            scene.collection.objects.link(obj)
            obj.matrix_world = world
    scene.world = bpy.data.worlds.new("Uniform")
    scene.world.use_nodes = True
    bg = scene.world.node_tree.nodes.get("Background")
    bg.inputs[0].default_value = (1, 1, 1, 1)
    bg.inputs[1].default_value = 1.0
    if not 5 <= args.vertical_fov <= 120:
        raise ValueError("垂直视角需在5至120度")
    camera = bpy.data.cameras.new("reference")
    camera.sensor_fit = "VERTICAL"
    camera.lens = camera.sensor_height / (2 * np.tan(np.deg2rad(args.vertical_fov) / 2))
    cam = bpy.data.objects.new("view", camera)
    scene.collection.objects.link(cam)
    scene.camera = cam
    eye = Vector(args.eye)
    back = (eye - Vector(args.target)).normalized()
    right = Vector((0, 1, 0)).cross(back).normalized()
    up = back.cross(right)
    cam.matrix_world = Matrix([right, up, back]).transposed().to_4x4()
    cam.location = eye
    scene.render.engine = "CYCLES"
    c = scene.cycles
    c.device = "CPU"
    c.samples = args.samples
    c.seed = args.seed
    c.use_denoising = False
    c.use_adaptive_sampling = False
    c.max_bounces = 24
    c.transmission_bounces = 16
    c.diffuse_bounces = 12
    c.glossy_bounces = 12
    c.sample_clamp_direct = 0
    c.sample_clamp_indirect = 0
    c.blur_glossy = 0
    r = scene.render
    r.resolution_x = args.width
    r.resolution_y = args.height
    r.resolution_percentage = 100
    r.image_settings.file_format = "OPEN_EXR"
    r.image_settings.color_depth = "32"
    r.image_settings.color_mode = "RGB"
    r.filepath = str((args.output / "linear.exr").resolve())
    (args.output / "metadata.json").write_text(
        json.dumps(dict(version=bpy.app.version_string, **vars(args)), default=str),
        encoding="utf8",
    )
    bpy.ops.render.render(write_still=True)


p = argparse.ArgumentParser()
p.add_argument("asset", type=Path)
p.add_argument("output", type=Path)
p.add_argument("--eye", nargs=3, type=float, default=[6, 1.55, -6])
p.add_argument("--target", nargs=3, type=float, default=[4, 1.4, 0])
p.add_argument(
    "--surfaces",
    type=lambda path: json.loads(Path(path).read_text(encoding="utf-8-sig")),
    default=[],
)
p.add_argument("--seed", type=int, default=24301)
p.add_argument("--samples", type=int, default=64)
p.add_argument("--vertical-fov", type=float, default=45.0)
p.add_argument("--width", type=int, default=384)
p.add_argument("--height", type=int, default=216)
run(p.parse_args(sys.argv[sys.argv.index("--") + 1 :]))
