"""米制窗洞标定室。+Z 端墙开孔，-Z 为测量面。所有墙面向内，不使用补光。"""

import argparse
import json
import math
import struct
from pathlib import Path


def quad(points):
    return [points[i] for i in (0, 1, 2, 0, 2, 3)]


def geometry(mode):
    def front(x0, x1, y0, y1):
        return quad([(x0, y0, 2), (x0, y1, 2), (x1, y1, 2), (x1, y0, 2)])

    walls = [
        (quad([(-2, 0, -2), (2, 0, -2), (2, 3, -2), (-2, 3, -2)]), (0, 0, 1)),
        (quad([(-2, 0, -2), (-2, 0, 2), (2, 0, 2), (2, 0, -2)]), (0, 1, 0)),
        (quad([(-2, 3, 2), (-2, 3, -2), (2, 3, -2), (2, 3, 2)]), (0, -1, 0)),
        (quad([(-2, 0, 2), (-2, 0, -2), (-2, 3, -2), (-2, 3, 2)]), (1, 0, 0)),
        (quad([(2, 0, -2), (2, 0, 2), (2, 3, 2), (2, 3, -2)]), (-1, 0, 0)),
    ]
    if mode != "open":
        panes = (
            front(-2, -1, 0, 3)
            + front(1, 2, 0, 3)
            + front(-1, 1, 0, 0.75)
            + front(-1, 1, 2.25, 3)
        )
        if mode == "closed":
            panes += front(-1, 1, 0.75, 2.25)
        walls.append((panes, (0, 0, -1)))
    if mode == "double":
        # 在中间放置隔断，仅右侧有门洞；中心测量面不能直接看见窗心。
        walls.append((quad([(-2, 0, 0), (-2, 3, 0), (1, 3, 0), (1, 0, 0)]), (0, 0, -1)))
    return walls


def save(path, mode):
    walls = geometry(mode)
    xyz = [p for face, _ in walls for p in face]
    normals = [normal for face, normal in walls for _ in face]
    vertices = b"".join(struct.pack("<3f", *v) for v in xyz + normals)
    length = len(vertices) // 2
    doc = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "buffers": [{"byteLength": 2 * length}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": i * length, "byteLength": length}
            for i in range(2)
        ],
        "accessors": [
            {"bufferView": i, "componentType": 5126, "count": len(xyz), "type": "VEC3"}
            for i in range(2)
        ],
        "meshes": [
            {
                "primitives": [
                    {"attributes": {"POSITION": 0, "NORMAL": 1}, "material": 0}
                ]
            }
        ],
        "materials": [
            {
                "doubleSided": True,
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0.5, 0.5, 0.5, 1],
                    "metallicFactor": 0,
                    "roughnessFactor": 1,
                },
            }
        ],
    }
    doc["accessors"][0].update({"min": [-2, 0, -2], "max": [2, 3, 2]})
    data = json.dumps(doc).encode()
    data += b" " * (-len(data) % 4)
    with path.open("xb") as f:
        f.write(
            struct.pack(
                "<4sIII4s",
                b"glTF",
                2,
                28 + len(data) + len(vertices),
                len(data),
                b"JSON",
            )
        )
        f.write(data)
        f.write(struct.pack("<I4s", len(vertices), b"BIN\0"))
        f.write(vertices)


def form_factor(a, b, d):
    # 中心微元到正对矩形的立体角余弦积分除以 pi。仅为直接照度系数，不含 BRDF、多跳或降噪。
    x, y = a / d, b / d

    def term(u, v):
        q = math.sqrt(1 + u * u)
        return u / q * math.atan(v / q)

    return 2 / math.pi * (term(x, y) + term(y, x))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    args.root.mkdir(parents=True, exist_ok=False)
    for name in ("closed", "window", "open", "double"):
        save(args.root / (name + ".glb"), name)
    print("center direct E / (pi L):", form_factor(1, 0.75, 4), form_factor(2, 1.5, 4))
