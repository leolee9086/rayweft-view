"""生成共享实例阵列，配合 --bench-selection；程式回放，不占用鼠标和键盘。"""
import argparse
import json
from pathlib import Path
import struct


def fixture(folder, side=40):
    folder.mkdir(parents=True, exist_ok=False)
    pts = [(x, y, z) for z in (-.35, .35) for y in (-.4, .4) for x in (-.4, .4)]
    idx = [0, 1, 3, 3, 2, 0, 4, 6, 7, 7, 5, 4, 0, 2, 6, 6, 4, 0,
           1, 5, 7, 7, 3, 1, 0, 4, 5, 5, 1, 0, 2, 3, 7, 7, 6, 2]
    data = b"".join(struct.pack("<3f", *pts[i]) for i in idx)
    nodes = [dict(name="assembly", children=list(range(1, 1+side*side)))]
    for j in range(side):
        for i in range(side):
            name = "sample" if i == j == side//2 else f"cell-{i}-{j}"
            nodes.append(dict(name=name, mesh=0, translation=[i-side//2, j-side//2, .15*((i+j)%3)]))
    scene = dict(asset={"version": "2.0"}, scene=0, scenes=[dict(nodes=[0])], nodes=nodes,
                 meshes=[dict(primitives=[dict(attributes=dict(POSITION=0))])],
                 accessors=[dict(bufferView=0, componentType=5126, type="VEC3", count=len(idx),
                                 min=list(map(min, zip(*pts))), max=list(map(max, zip(*pts))))],
                 bufferViews=[dict(buffer=0, byteLength=len(data))],
                 buffers=[dict(uri="cells.bin", byteLength=len(data))])
    (folder / "cells.bin").write_bytes(data)
    (folder / "scene.gltf").write_text(json.dumps(scene), encoding="utf8")


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("folder", type=Path)
    p.add_argument("--side", type=int, default=40)
    args = p.parse_args()
    fixture(args.folder, args.side)
