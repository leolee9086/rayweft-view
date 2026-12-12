"""OpenUSD / MaterialX sidecar. Only official standard files leave the job directory."""

import sys, json, os, array, shutil, tempfile, uuid, struct
from pathlib import Path
from pxr import Usd, UsdGeom, UsdShade, Sdf, Gf, Vt, Ar
import MaterialX as mx
from looks import graph, read_material

T = Sdf.ValueTypeNames
TYPES = {
    "color3": T.Color3f,
    "vector3": T.Vector3f,
    "vector2": T.Float2,
    "float": T.Float,
    "boolean": T.Bool,
    "integer": T.Int,
    "filename": T.Asset,
    "surfaceshader": T.Token,
}


def put(shader, key, ty, value):
    port = shader.CreateInput(key, ty)
    if isinstance(value, UsdShade.Output):
        port.ConnectToSource(value)
    else:
        port.Set(value)
    return port


def shader(stage, path, kind):
    n = UsdShade.Shader.Define(stage, path)
    n.CreateIdAttr(kind)
    return n


def make_material(stage, i, look, asset):
    path = f"/Model/Looks/M{i}"
    mat = UsdShade.Material.Define(stage, path)
    prim = mat.GetPrim()
    prim.SetDisplayName(look["name"])
    s = look["settings"]
    maps = look["maps"]
    # 可编辑的命名属性保留未接线通道与编辑语义；实际渲染不依赖这些属性。
    for k, v in s.items():
        if isinstance(v, list):
            ty = T.DoubleArray
            v = Vt.DoubleArray(v)
        else:
            ty = T.Bool if isinstance(v, bool) else T.Double
        prim.CreateAttribute("rayweft:" + k, ty).Set(v)
    for k, v in enumerate(maps):
        if v is not None:
            prim.CreateAttribute("rayweft:map" + str(k), T.Asset).Set(
                Sdf.AssetPath(asset(v))
            )
    # 通用查看器使用 Preview Surface；支持 MaterialX 的渲染器读取同一套 OpenPBR 图。
    p = shader(stage, path + "/Preview", "UsdPreviewSurface")
    mat.CreateSurfaceOutput().ConnectToSource(p.CreateOutput("surface", T.Token))
    if any(v is not None for v in maps):
        st = shader(stage, path + "/ST", "UsdPrimvarReader_float2")
        put(st, "varname", T.String, "st")
        uv = shader(stage, path + "/UV", "UsdTransform2d")
        put(uv, "in", T.Float2, st.CreateOutput("result", T.Float2))
        import math

        theta = math.radians(s["degrees"])
        sy = s["repeat"][1]
        put(uv, "scale", T.Float2, Gf.Vec2f(*s["repeat"]))
        put(uv, "rotation", T.Float, -s["degrees"])
        put(
            uv,
            "translation",
            T.Float2,
            Gf.Vec2f(
                s["offset"][0] - math.sin(theta) * sy,
                1 - s["offset"][1] - math.cos(theta) * sy,
            ),
        )

    def channel(k, key, ty, value, out="rgb"):
        if maps[k] is None:
            if value is not None:
                put(p, key, ty, value)
            return
        t = shader(stage, path + "/Texture" + str(k), "UsdUVTexture")
        put(t, "file", T.Asset, Sdf.AssetPath(asset(maps[k])))
        put(t, "st", T.Float2, uv.CreateOutput("result", T.Float2))
        for axis in "ST":
            put(t, "wrap" + axis, T.Token, "repeat")
        put(t, "sourceColorSpace", T.Token, "sRGB" if k in (0, 4) else "raw")
        if k == 1:
            strength = s["normal"]
            put(t, "scale", T.Float4, Gf.Vec4f(2 * strength, 2 * strength, 2, 1))
            put(t, "bias", T.Float4, Gf.Vec4f(-strength, -strength, -1, 0))
        else:
            rgb = [value] * 3 if isinstance(value, (int, float)) else list(value)
            put(t, "scale", T.Float4, Gf.Vec4f(*rgb, s["base"][3] if k == 0 else 1.0))
            if k == 5:
                put(t, "bias", T.Float4, Gf.Vec4f(1 - s["ao"], 0, 0, 0))
        put(p, key, ty, t.CreateOutput(out, T.Float3 if out == "rgb" else T.Float))
        if k == 0 and s["cutoff"] > 0:
            put(p, "opacity", T.Float, t.CreateOutput("a", T.Float))

    channel(0, "diffuseColor", T.Color3f, Gf.Vec3f(*s["base"][:3]))
    channel(1, "normal", T.Normal3f, None)
    channel(2, "roughness", T.Float, s["rough"], "g")
    channel(3, "metallic", T.Float, s["metal"], "b")
    channel(
        4,
        "emissiveColor",
        T.Color3f,
        Gf.Vec3f(*[c * s["intensity"] for c in s["emission"]]),
    )
    channel(5, "occlusion", T.Float, s["ao"], "r")
    if maps[0] is None or not s["cutoff"]:
        put(p, "opacity", T.Float, s["base"][3] * (1 - s["transmission"] * 0.9))
    for field, key in [
        ("ior", "ior"),
        ("clearcoat", "coat"),
        ("clearcoatRoughness", "coat_rough"),
        ("opacityThreshold", "cutoff"),
    ]:
        put(p, field, T.Float, s[key])
    d = graph(look, asset)
    nodes = {}
    for n in d.getNodes():
        if n.getType() == "material":
            continue
        nd = n.getNodeDef()
        if nd is None:
            raise ValueError("Missing MaterialX definition: " + n.getName())
        sh = shader(stage, path + "/MX_" + n.getName(), nd.getName())
        sh.CreateOutput("out", TYPES[n.getType()])
        nodes[n.getName()] = sh
    for name, sh in nodes.items():
        for inp in d.getNode(name).getInputs():
            ty = inp.getType()
            source = inp.getNodeName()
            if source:
                v = nodes[source].GetOutput("out")
            elif ty == "filename":
                v = Sdf.AssetPath(inp.getValueString())
            elif ty in ("vector3", "color3", "vector2"):
                v = (Gf.Vec2f if ty == "vector2" else Gf.Vec3f)(
                    *inp.getValue().asTuple()
                )
            else:
                v = inp.getValue()
            port = put(sh, inp.getName(), TYPES[ty], v)
            if inp.hasColorSpace():
                port.GetAttr().SetColorSpace(inp.getColorSpace())
    mat.CreateSurfaceOutput("mtlx").ConnectToSource(nodes["Surface"].GetOutput("out"))
    return mat


def read_array(f, n, dim, kind="f"):
    data = array.array(kind)
    data.fromfile(f, n * dim)
    if dim == 1:
        return Vt.IntArray.FromBuffer(data)
    if dim == 2:
        for i in range(1, len(data), 2):
            data[i] = 1 - data[i]
    return (Vt.Vec3fArray if dim == 3 else Vt.Vec2fArray).FromBuffer(
        memoryview(data).cast("B").cast("f", (n, dim))
    )


def write_stage(dst, request, asset):
    stage = Usd.Stage.CreateNew(str(dst))
    root = UsdGeom.Xform.Define(stage, "/Model")
    stage.SetDefaultPrim(root.GetPrim())
    UsdGeom.SetStageUpAxis(stage, UsdGeom.Tokens.y)
    UsdGeom.SetStageMetersPerUnit(stage, 1.0)
    UsdGeom.Scope.Define(stage, "/Model/Looks")
    UsdGeom.Scope.Define(stage, "/Model/Nodes")
    UsdGeom.Scope.Define(stage, "/Model/Geometry")
    looks = request["looks"]
    mats = [make_material(stage, i, l, asset) for i, l in enumerate(looks)]
    with open("geometry.bin", "rb") as f:
        for i, parts in enumerate(request["meshes"]):
            base = f"/Model/Geometry/G{i}"
            UsdGeom.Xform.Define(stage, base)
            for j, (mid, n, ni, nn, nt) in enumerate(parts):
                obj = UsdGeom.Mesh.Define(stage, base + "/Part" + str(j))
                p = read_array(f, n, 3)
                obj.CreatePointsAttr(p)
                obj.CreateExtentAttr(UsdGeom.PointBased.ComputeExtent(p))
                obj.CreateFaceVertexIndicesAttr(read_array(f, ni, 1, "i"))
                obj.CreateFaceVertexCountsAttr(Vt.IntArray(ni // 3, 3))
                obj.CreateSubdivisionSchemeAttr("none")
                if nn:
                    obj.CreateNormalsAttr(read_array(f, nn, 3))
                    obj.SetNormalsInterpolation("vertex")
                if nt:
                    UsdGeom.PrimvarsAPI(obj).CreatePrimvar(
                        "st", T.TexCoord2fArray, "vertex"
                    ).Set(read_array(f, nt, 2))
                obj.CreateDoubleSidedAttr(looks[mid]["settings"]["double"])
                local = UsdShade.Material.Define(stage, base + "/M" + str(mid))
                local.GetPrim().GetReferences().AddInternalReference(
                    mats[mid].GetPath()
                )
                UsdShade.MaterialBindingAPI.Apply(obj.GetPrim()).Bind(local)
    # 仅隐藏原型容器，引用子 prim 时不继承祖先可见性。材质绑定在引用子树内，避免实例关系越界。
    UsdGeom.Imageable(stage.GetPrimAtPath("/Model/Geometry")).CreateVisibilityAttr(
        "invisible"
    )
    paths = {}
    nodes = request["nodes"]

    def place(i):
        if i in paths:
            return paths[i]
        n = nodes[i]
        parent = place(n["parent"]) if n["parent"] is not None else "/Model/Nodes"
        path = parent + "/N" + str(i)
        paths[i] = path
        obj = UsdGeom.Xform.Define(stage, path)
        obj.GetPrim().SetDisplayName(n["name"])
        obj.AddTransformOp().Set(Gf.Matrix4d(*n["matrix"]))
        if n["mesh"] is not None:
            k = n["mesh"]
            inst = stage.DefinePrim(path + "/Shape", "Xform")
            inst.GetReferences().AddInternalReference(f"/Model/Geometry/G{k}")
            inst.SetInstanceable(True)
        return path

    for i in range(len(nodes)):
        place(i)
    stage.GetRootLayer().Save()


def publish(path):
    job = json.loads(Path("request.json").read_text(encoding="utf-8"))
    suffix = path.suffix.lower()
    packed = suffix == ".usdz"
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        root = Path(tmp)
        resource = "textures" if packed else "textures_" + uuid.uuid4().hex[:12]
        folder = root / resource
        folder.mkdir()
        images = list(Path(".").glob("t*.png"))
        for p in images:
            shutil.copyfile(p, folder / p.name)
        asset = lambda i: resource + "/t" + str(i) + ".png"
        target = root / path.name
        if suffix == ".mtlx":
            doc = graph(job["looks"][0], asset)
            target.write_text(mx.writeToXmlString(doc), encoding="utf-8")
        elif packed:
            layer = root / "model.usdc"
            write_stage(layer, job, asset)
            with Sdf.ZipFileWriter.CreateNew(str(target)) as writer:
                writer.AddFile(str(layer), "model.usdc")
                for p in images:
                    writer.AddFile(str(folder / p.name), resource + "/" + p.name)
        else:
            write_stage(target, job, asset)
        if path.exists():
            raise FileExistsError(path)
        # Windows rename 不覆盖同名文件。先发布资源再发布入口；异常时只回收本次资源。
        moved = None
        if images and not packed:
            moved = path.parent / resource
            folder.rename(moved)
        try:
            target.rename(path)
        except Exception:
            if moved:
                moved.rename(folder)
            raise


def load_stage(path):
    stage = Usd.Stage.Open(str(path))
    root = stage.GetDefaultPrim()
    if not root or not root.GetChild("Geometry") or not root.GetChild("Nodes"):
        raise ValueError("支持重开本编辑器导出的 OpenUSD 静态场景，未识别该场景布局")

    def number(p):
        return int(p.GetName()[1:])

    looks = []
    images = {}
    materials = []
    albedos = []
    for prim in sorted(root.GetChild("Looks").GetChildren(), key=number):
        settings = {}
        maps = [None] * 8
        for a in prim.GetAttributes():
            if not a.GetName().startswith("rayweft:"):
                continue
            key = a.GetBaseName()
            v = a.Get()
            if key.startswith("map"):
                k = int(key[3:])
                ref = v.resolvedPath
                if not ref:
                    raise ValueError("无法定位贴图 " + v.path)
                if ref not in images:
                    index = len(images)
                    images[ref] = index
                    asset = Ar.GetResolver().OpenAsset(Ar.ResolvedPath(ref))
                    if not asset:
                        raise ValueError("无法载入贴图 " + ref)
                    data = asset.GetBuffer()
                    Path(f"t{index}.png").write_bytes(data)
                maps[k] = images[ref]
            else:
                settings[key] = list(v) if isinstance(v, Vt.DoubleArray) else v
        name = prim.GetDisplayName() or prim.GetName()
        looks.append(dict(name=name, settings=settings, maps=maps))
        item = dict(
            name=name,
            color=settings["base"],
            double=settings["double"],
            cutoff=settings["cutoff"] or None,
        )
        if maps[0] is not None:
            if maps[0] not in albedos:
                albedos.append(maps[0])
            item["image"] = albedos.index(maps[0])
        materials.append(item)
    nodes = []

    def visit(prim):
        i = len(nodes)
        transform = UsdGeom.Xformable(prim).GetLocalTransformation()
        node = dict(
            name=prim.GetDisplayName(), matrix=[x for row in transform for x in row]
        )
        nodes.append(node)
        shape = prim.GetChild("Shape")
        if shape:
            refs = shape.GetMetadata("references").GetAppliedItems()
            node["mesh"] = int(refs[0].primPath.name[1:])
        node["children"] = [
            visit(c) for c in prim.GetChildren() if c.GetName().startswith("N")
        ]
        return i

    roots = root.GetChild("Nodes").GetChildren()
    if len(roots) == 1:
        visit(roots[0])
    else:
        nodes.append(
            dict(name="Model", matrix=[x for row in Gf.Matrix4d(1) for x in row])
        )
        nodes[0]["children"] = [visit(p) for p in roots]
    groups = sorted(root.GetChild("Geometry").GetChildren(), key=number)
    header = json.dumps(
        dict(nodes=nodes, meshes=len(groups), materials=materials, images=len(albedos))
    ).encode()
    with open("scene.bin", "wb") as out:

        def blob(data):
            out.write(struct.pack("<Q", len(data)))
            out.write(data)

        out.write(b"RWAS0001")
        blob(header)
        for g in groups:
            parts = [p for p in g.GetChildren() if p.IsA(UsdGeom.Mesh)]
            out.write(struct.pack("<I", len(parts)))
            for p in parts:
                mesh = UsdGeom.Mesh(p)
                pos = mesh.GetPointsAttr().Get()
                idx = mesh.GetFaceVertexIndicesAttr().Get()
                n = len(pos)
                mat = UsdShade.MaterialBindingAPI(p).ComputeBoundMaterial()[0]
                mid = number(mat.GetPrim())
                if any(v != 3 for v in mesh.GetFaceVertexCountsAttr().Get()):
                    raise ValueError("需要三角网格")
                normals = mesh.GetNormalsAttr().Get() or Vt.Vec3fArray(n)
                st = UsdGeom.PrimvarsAPI(p).GetPrimvar("st")
                uv = st.ComputeFlattened() if st else Vt.Vec2fArray(n)
                if len(uv) != n or len(normals) != n:
                    raise ValueError("需要逐顶点 UV 与法线")
                coords = array.array("f")
                coords.frombytes(memoryview(uv).cast("B"))
                for j in range(1, len(coords), 2):
                    coords[j] = 1 - coords[j]
                out.write(struct.pack("<III", mid, n, len(idx)))
                for v in [pos, normals, coords, idx]:
                    out.write(memoryview(v).cast("B"))
        for i in albedos:
            blob(Path(f"t{i}.png").read_bytes())
    return looks


if __name__ == "__main__":
    sys.stderr.reconfigure(encoding="utf-8")
    action, filename = sys.argv[1:]
    path = Path(filename)
    if action == "save":
        publish(path)
    else:
        results = [read_material(path)] if action == "material" else load_stage(path)
        Path("looks.json").write_text(
            json.dumps(results, allow_nan=False), encoding="utf-8"
        )
