"""OpenPBR 参数和通道转 MaterialX 图。USD 的 mtlx 渲染上下文使用同一张图。"""

from pathlib import Path
import MaterialX as mx

LIB = mx.createDocument()
mx.loadLibraries(mx.getDefaultDataLibraryFolders(), mx.getDefaultDataSearchPath(), LIB)
KEYS = [
    "base_color",
    "geometry_normal",
    "specular_roughness",
    "base_metalness",
    "emission_color",
    "occlusion",
    "transmission_weight",
    "specular_weight",
]
SCALARS = {
    "rough": "specular_roughness",
    "metal": "base_metalness",
    "spec": "specular_weight",
    "transmission": "transmission_weight",
    "ior": "specular_ior",
    "coat": "coat_weight",
    "coat_rough": "coat_roughness",
    "intensity": "emission_luminance",
    "thin": "geometry_thin_walled",
}


def text(value):
    if isinstance(value, bool):
        return str(value).lower()
    if isinstance(value, (list, tuple)):
        return ", ".join(map(str, value))
    return str(value)


def graph(look, asset):
    d = mx.createDocument()
    s = look["settings"]

    def node(category, name, kind):
        return d.addNode(category, name, kind)

    def port(n, name, kind, value):
        p = n.addInput(name, kind)
        if isinstance(value, mx.Node):
            p.setConnectedNode(value)
        else:
            p.setValueString(text(value))
        return p

    def op(cat, name, kind, a, b, btype=None):
        n = node(cat, name, kind)
        port(n, "in1", kind, a)
        port(n, "in2", btype or kind, b)
        return n

    uv = op(
        "multiply",
        "Tiling",
        "vector2",
        node("texcoord", "Coords", "vector2"),
        s["repeat"],
    )
    rot = node("rotate2d", "Rotation", "vector2")
    port(rot, "in", "vector2", uv)
    port(rot, "amount", "float", s["degrees"])
    uv = op("add", "Offset", "vector2", rot, s["offset"])
    pbr = node("open_pbr_surface", "Surface", "surfaceshader")
    values = {key: s[k] for k, key in SCALARS.items()}
    values.update(
        base_color=s["base"][:3],
        geometry_opacity=s["base"][3],
        emission_color=s["emission"],
    )
    # 色彩纹理按 sRGB，数据纹理在线性空间。ORM 分量单独提取，避免误读绿/蓝通道。
    for k, slot in enumerate(look["maps"]):
        if slot is None:
            continue
        kind = "vector3" if k == 1 else "color3"
        n = node(
            "triplanarprojection" if s["planar"] else "image", "Map" + str(k), kind
        )
        for key in ["filex", "filey", "filez"] if s["planar"] else ["file"]:
            port(n, key, "filename", asset(slot)).setColorSpace(
                "srgb_texture" if k in (0, 4) else "lin_rec709"
            )
        if not s["planar"]:
            port(n, "texcoord", "vector2", uv)
        key = KEYS[k]
        if k == 1:
            normal = node("normalmap", "Normals", "vector3")
            port(normal, "in", "vector3", n)
            port(normal, "scale", "float", s["normal"])
            values[key] = normal
        elif k in (0, 4):
            values[key] = op("multiply", "Weight" + str(k), "color3", n, values[key])
        else:
            val = node("extract", "Channel" + str(k), "float")
            port(val, "in", "color3", n)
            port(val, "index", "integer", {2: 1, 3: 2}.get(k, 0))
            if k == 5:
                mix = node("mix", "Occlusion", "float")
                port(mix, "fg", "float", val)
                port(mix, "bg", "float", 1.0)
                port(mix, "mix", "float", s["ao"])
                values["base_color"] = op(
                    "multiply", "Occluded", "color3", values["base_color"], mix, "float"
                )
            else:
                values[key] = op(
                    "multiply", "Weight" + str(k), "float", val, values[key]
                )
    for key, v in values.items():
        kind = {
            "base_color": "color3",
            "emission_color": "color3",
            "geometry_normal": "vector3",
            "geometry_thin_walled": "boolean",
        }.get(key, "float")
        port(pbr, key, kind, v)
    mat = node("surfacematerial", "Material", "material")
    port(mat, "surfaceshader", "surfaceshader", pbr)
    mat.setAttribute("uiname", look["name"])
    # 双面和裁切属几何语义。单材质文件使用标准 propertyset 保留它们及未接线时的强度。
    ps = d.addPropertySet("SurfaceProperties")
    for key in ["double", "cutoff", "normal", "ao", "planar"]:
        ps.setPropertyValue(key, s[key])
    d.setDataLibrary(LIB)
    ok, error = d.validate()
    if not ok:
        raise ValueError(error)
    return d


def read_material(path):
    import xml.etree.ElementTree as ET

    root = ET.parse(path).getroot()
    shader = root.find("open_pbr_surface")
    if shader is None:
        raise ValueError("需要 OpenPBR Surface 材质")

    def value(n, key, default):
        p = n.find("input[@name='%s']" % key) if n is not None else None
        if p is None or "value" not in p.attrib:
            return default
        v = p.get("value")
        return {"boolean": lambda: v == "true", "float": lambda: float(v)}.get(
            p.get("type"), lambda: [float(x) for x in v.split(",")]
        )()

    def named(name):
        return root.find("*[@name='%s']" % name)

    s = dict(
        base=[1.0, 1.0, 1.0, 1.0],
        spec=1.0,
        metal=0.0,
        rough=0.3,
        ao=1.0,
        normal=1.0,
        emission=[1.0] * 3,
        intensity=0.0,
        transmission=0.0,
        ior=1.5,
        thin=False,
        double=True,
        cutoff=0.0,
        coat=0.0,
        coat_rough=0.1,
        planar=False,
    )
    for p in root.findall("propertyset/property"):
        if p.get("name") in ("double", "cutoff", "normal", "ao", "planar"):
            s[p.get("name")] = (
                p.get("value") == "true"
                if p.get("type") == "boolean"
                else float(p.get("value"))
            )
    for key, input_name in SCALARS.items():
        v = value(shader, input_name, s[key])
        s[key] = (
            value(named("Weight" + str(KEYS.index(input_name))), "in2", v)
            if input_name in KEYS
            else v
        )
    base = value(named("Occluded"), "in1", value(shader, "base_color", [1.0] * 3))
    s["base"] = value(named("Weight0"), "in2", base) + [
        value(shader, "geometry_opacity", 1.0)
    ]
    s["emission"] = value(
        named("Weight4"), "in2", value(shader, "emission_color", [1.0] * 3)
    )
    s.update(
        repeat=value(named("Tiling"), "in2", [1.0, 1.0]),
        offset=value(named("Offset"), "in2", [0.0, 0.0]),
        degrees=value(named("Rotation"), "amount", 0.0),
    )
    maps = [None] * 8
    for k in range(8):
        n = named("Map" + str(k))
        if n is None:
            continue
        src = (path.parent / n.find("input[@type='filename']").get("value")).resolve()
        if not src.is_relative_to(path.parent.resolve()):
            raise ValueError("贴图必须位于材质目录中")
        Path(f"t{k}.png").write_bytes(src.read_bytes())
        maps[k] = k
    return dict(name=path.stem, settings=s, maps=maps)
