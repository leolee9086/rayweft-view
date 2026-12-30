"""近法向白炉：用标准库生成 glTF 镜面色卡，独立核对光纬原始线性积分。

在光纬项目根目录（PowerShell）运行：
  python tools/indoor-reference.py make target/indoor163/physical
  # 执行 make 末尾打印的命令；可替换可执行文件或另换种子和输出任务名。
  python tools/indoor-reference.py check target/indoor163/physical/run

同平面、无其他几何，入射辐亮度处处为 1。光滑法向极限下黑底返回 F0；
关闭镜面的 Lambert 表面返回反照率；灰底返回 F0 + (1-F0)*rho。
不把该极限冒充完整 GGX 积分：非纯漫反射色卡选小视场、小但非零的粗糙度，
以混合误差检出材质映射错误，不能据此验证场景中的多跳输运或降噪。
"""
import argparse
import json
import math
import statistics
import struct
import zlib
from pathlib import Path


WIDTH, HEIGHT, FOV, DIST = 128, 64, 6, 8
TEXEL = (128, 192, 255, 128)  # RGB sRGB，A 线性，同张纹理考察两种语义。
WHITE = (1., 1., 1.)
BLACK = (0., 0., 0.)
TILE = (0.0235294122248888,) * 3
ABS, REL = 0.0006, 0.01  # 接近零时不用相对误差；其余允许 1% 的工程误差。


def swatches():
    # position = (column, row) 从左上往右下；不复用渲染器的材质导入或 LUT。
    yield "plain", BLACK, None
    yield "floor", BLACK, (1000, TILE, 1, False)
    yield "ceiling", BLACK, (1000, BLACK, 1, False)
    yield "lambert", (0.15, 0.35, 0.65), (1.5, WHITE, 0, False)
    yield "tint", BLACK, (1000, (0.36, 0.15, 0.06), 0.7, False)
    yield "texture", BLACK, (1000, (0.75, 0.5, 0.25), 0.8, True)
    yield "mixed", (0.2, 0.4, 0.6), (1000, (0.2,) * 3, 0.75, False)
    yield "white", WHITE, (1000, (0.35,) * 3, 1, False)


def linear(x):
    v = x / 255
    return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4


def expected():
    for i, (name, base, ext) in enumerate(swatches()):
        ior, color, weight, mapped = ext or (1.5, WHITE, 1, False)
        if mapped:
            color = [c * linear(x) for c, x in zip(color, TEXEL)]
            weight *= TEXEL[3] / 255
        factor = ((ior - 1) / (ior + 1)) ** 2
        f0 = [weight * min(1, factor * c) for c in color]
        rgb = [a + (1 - max(f0)) * b for a, b in zip(f0, base)]
        # 每格 32×32，四边各留 6 像素，避开边界抖动。
        yield dict(name=name, xywh=[32 * (i % 4) + 6, 32 * (i // 4) + 6, 20, 20],
                   normal_f0=f0, rgb=rgb)


def png():
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    header = struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(bytes((0, *TEXEL)))) + chunk(b"IEND", b""))


def build_glb():
    binary = bytearray()
    views, accessors, materials, primitives = [], [], [], []

    def view(data):
        binary.extend(bytes(-len(binary) % 4))
        views.append(dict(buffer=0, byteOffset=len(binary), byteLength=len(data)))
        binary.extend(data)
        return len(views) - 1

    def accessor(points, **bounds):
        n = len(points[0])
        data = b"".join(struct.pack(f"<{n}f", *p) for p in points)
        accessors.append(dict(bufferView=view(data), componentType=5126, count=len(points),
                              type=f"VEC{n}", **bounds))
        return len(accessors) - 1

    uv = [(0, 1), (1, 1), (1, 0), (0, 1), (1, 0), (0, 0)]
    coords = accessor(uv)
    normals = accessor([(0, 0, 1)] * 6)
    h = DIST * math.tan(math.radians(FOV / 2))
    for i, (name, base, ext) in enumerate(swatches()):
        # 让三角形顶点与透视投影的像素格相符。材料之间没有厚度、遮挡或间接反弹。
        x, y = (i % 4 - 2) * h, (1 - i // 4) * h
        corners = [(x + u * h, y - v * h, 0) for u, v in uv]
        pos = accessor(corners, min=[x, y - h, 0], max=[x + h, y, 0])
        attrs = dict(POSITION=pos, NORMAL=normals, TEXCOORD_0=coords)
        primitives.append(dict(attributes=attrs, material=i))
        pbr = dict(baseColorFactor=[*base, 1], metallicFactor=0, roughnessFactor=0.1)
        material = dict(name=name, pbrMetallicRoughness=pbr)
        if ext:
            ior, color, weight, mapped = ext
            spec = dict(specularColorFactor=color, specularFactor=weight)
            if mapped:
                spec.update(specularTexture=dict(index=0), specularColorTexture=dict(index=0))
            material["extensions"] = {"KHR_materials_ior": {"ior": ior},
                                      "KHR_materials_specular": spec}
        materials.append(material)
    image = view(png())
    doc = dict(asset=dict(version="2.0"), scene=0, nodes=[dict(mesh=0)], scenes=[dict(nodes=[0])],
               extensionsUsed=["KHR_materials_ior", "KHR_materials_specular"],
               meshes=[dict(primitives=primitives)], materials=materials, accessors=accessors,
               bufferViews=views, buffers=[dict(byteLength=len(binary))], textures=[dict(source=0)],
               images=[dict(bufferView=image, mimeType="image/png")])
    text = json.dumps(doc, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    binary.extend(bytes(-len(binary) % 4))
    return (struct.pack("<4sII", b"glTF", 2, 28 + len(text) + len(binary))
            + struct.pack("<I4s", len(text), b"JSON") + text
            + struct.pack("<I4s", len(binary), b"BIN\0") + binary)


def generate(root):
    root.mkdir(exist_ok=False, parents=True)
    (root / "cards.glb").write_bytes(build_glb())
    manifest = dict(size=[WIDTH, HEIGHT], vertical_fov=FOV, distance=DIST, uniform_sky=1,
                    reference="smooth-normal-limit", atol=ABS, rtol=REL, cards=list(expected()))
    (root / "reference.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print("$env:THREERT_APPROX='0'; $env:THREERT_CACHE='0'; $env:THREERT_LIGHT_REUSE='0'; "
          "$env:THREERT_INDIRECT_REUSE='0'; $env:THREERT_SEED='24301'; $env:RAYWEFT_OPEN_NR='0'")
    path = str(root).replace("'", "''")
    print(f"& ./target/release/rayweft-view.exe --render '{path}/cards.glb' '{path}' run "
          f"--width {WIDTH} --height {HEIGHT} --eye 0 0 {DIST} --target 0 0 0 --vertical-fov {FOV} "
          "--uniform-sky 1 --frames 512 --bounce-cap 2 --no-fast-bounce --sample-stats")


def decode_tile(raw, encoding, size):
    # OpenEXR：当压缩不省空间时，块按原码保存。RLE 和 ZIP 使用相同的预测/交织。
    if len(raw) == size:
        return raw
    if len(raw) > size:
        raise ValueError("EXR 数据块过大")
    if encoding == 1:
        packed = bytearray()
        i = 0
        while i < len(raw):
            count = raw[i]
            i += 1
            if count < 128:
                packed.extend(bytes([raw[i]]) * (count + 1))
                i += 1
            else:
                n = 256 - count
                packed.extend(raw[i:i + n])
                i += n
        if i != len(raw):
            raise ValueError("RLE 数据不完整")
    elif encoding in (2, 3):
        packed = bytearray(zlib.decompress(raw))
    else:
        raise ValueError(f"不支持 EXR 压缩方式 {encoding}")
    if len(packed) != size:
        raise ValueError("EXR 解码长度不符")
    for i in range(1, size):
        packed[i] = (packed[i - 1] + packed[i] - 128) & 255
    result = bytearray(size)
    result[::2], result[1::2] = packed[:size // 2], packed[size // 2:]
    return result


def pixels(path):
    """只解码光纬 image::Rgb32FImage 的单层、BGR float、分块 EXR。"""
    data = path.read_bytes()
    if struct.unpack_from("<II", data) != (20000630, 0x202):
        raise ValueError("需要光纬单层分块 EXR")
    attrs = {}
    pos = 8
    while data[pos]:
        key = data[pos:data.index(0, pos)]
        pos = data.index(0, pos + len(key) + 1) + 1
        size, = struct.unpack_from("<I", data, pos)
        attrs[key] = data[pos + 4:pos + 4 + size]
        pos += 4 + size
    channels = b"".join(struct.pack("<2sI4xII", c, 2, 1, 1) for c in (b"B", b"G", b"R"))
    if attrs[b"channels"] != channels + b"\0":
        raise ValueError("只接受线性 BGR float 三通道")
    x0, y0, xn, yn = struct.unpack("<4i", attrs[b"dataWindow"])
    width, height = xn + 1, yn + 1
    tw, th, level = struct.unpack("<IIB", attrs[b"tiles"])
    if (x0, y0, level) != (0, 0, 0) or (width, height) != (WIDTH, HEIGHT) or not tw or not th:
        raise ValueError("EXR 窗口或金字塔层级不符")
    rows = [[None] * width for _ in range(height)]
    count = math.ceil(width / tw) * math.ceil(height / th)
    for offset in struct.unpack_from(f"<{count}Q", data, pos + 1):
        tx, ty, lx, ly, size = struct.unpack_from("<5I", data, offset)
        x, y = tx * tw, ty * th
        if x >= width or y >= height or lx or ly or rows[y][x] is not None:
            raise ValueError("EXR 块坐标越界或重复")
        w, h = min(tw, width - x), min(th, height - y)
        tile = decode_tile(data[offset + 20:offset + 20 + size], attrs[b"compression"][0], 12 * w * h)
        for j in range(h):
            row = struct.unpack_from(f"<{3 * w}f", tile, 12 * w * j)
            if not all(map(math.isfinite, row)):
                raise ValueError("积分包含非有限值")
            rows[y + j][x:x + w] = zip(row[2*w:], row[w:2*w], row[:w])
    return rows


def measurement(folder):
    meta = json.loads((folder / "result.json").read_bytes())
    required = dict(product="raw-path-statistics", linear="native-path-mean-before-reconstruction",
                    size=[WIDTH, HEIGHT], uniform_sky=1, approx=0, fast_bounce=False, bounce_cap=2)
    for key, value in required.items():
        if meta[key] != value:
            raise ValueError(f"{folder}: {key}={meta[key]}，应为 {value}")
    t = meta["transport"]
    if t["radiance_cache"] != "off" or t["light_reuse_requested"] or t["indirect_reuse_requested"]:
        raise ValueError("白炉回归需禁用缓存和复用")
    pose = [*meta["eye"], *meta["target"], meta["vertical_fov"]]
    if math.dist(pose, [0, 0, DIST, 0, 0, 0, FOV]) > 1e-4:
        raise ValueError("不是参考机位")
    rows = pixels(folder / "sample-mean.exr")
    values = []
    for card in expected():
        x, y, w, h = card["xywh"]
        roi = [p for row in rows[y:y+h] for p in row[x:x+w]]
        values.append([statistics.fmean(ch) for ch in zip(*roi)])
    return meta["seed"], meta["frames"], values


def check(folders):
    # 不把一幅画内互相关联的像素或连续帧数当作独立重复。
    runs = [measurement(folder) for folder in folders]
    if len({s for s, _, _ in runs}) != len(runs) or len({f for _, f, _ in runs}) != 1:
        raise ValueError("比较要求每次使用不同种子、相同帧数")
    print(f"{len(runs)} seeds × {runs[0][1]} frames; threshold = {ABS} + {REL} × expected")
    passed = True
    for i, card in enumerate(expected()):
        samples = list(zip(*(run[i] for _, _, run in runs)))
        rgb = list(map(statistics.fmean, samples))
        target = card["rgb"]
        delta = [abs(v - t) for v, t in zip(rgb, target)]
        ok = all(e <= ABS + REL * t for e, t in zip(delta, target))
        passed &= ok
        signal = ""
        if len(runs) > 1:
            stderr = max(map(statistics.stdev, samples)) / math.sqrt(len(runs))
            signal = f" max_seed_stderr={stderr:.6f}"
        values = ", ".join(f"{x:.6f}" for x in rgb)
        print(f"{card['name']:8} RGB={values} max_abs={max(delta):.6f}{signal}", "PASS" if ok else "FAIL")
    if not passed:
        raise SystemExit("色卡超差：增加独立种子区分采样波动和系统偏差，勿用显示 PNG 判定。")


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="action", required=True)
    sub.add_parser("make").add_argument("root", type=Path)
    sub.add_parser("check").add_argument("runs", type=Path, nargs="+")
    args = p.parse_args()
    if args.action == "make":
        generate(args.root)
    else:
        check(args.runs)


if __name__ == "__main__":
    main()
