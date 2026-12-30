"""Equal-emission test. Put the lamp behind the camera, facing a Lambertian card.

python tools/indoor-emitter.py generate target/indoor163/lamps
Run the printed commands with the old and new executables (same seed).
uv run --with numpy --with openexr python tools/indoor-emitter.py check target/indoor163/lamps/panel target/indoor163/lamps/mapped
"""
import argparse
import json
import math
from pathlib import Path
import struct
import zlib

SIZE = 128
FOV = 35
ALBEDO = 0.6


def texture():
    # A square window of unit radiance; both encodings have area 0.25 m².
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    n = 256
    header = struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0)
    dark, white = bytes([0, 0, 0, 255]), bytes([255] * 4)
    frame = bytes(1) + dark * n
    strip = bytes(1) + dark * 96 + white * 64 + dark * 96
    pixels = frame * 96 + strip * 64 + frame * 96
    return (bytes.fromhex("89504e470d0a1a0a") + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def build(mapped):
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

    for lamp in (False, True):
        side = 2 if mapped or not lamp else 0.5
        grid = 16 if lamp else 1
        z = 2 if lamp else 0
        corners = [(0, 0), (1, 0), (1, 1), (0, 0), (1, 1), (0, 1)]
        uv = [((x + i) / grid, (y + j) / grid) for x in range(grid) for y in range(grid)
              for i, j in (corners[::-1] if lamp else corners)]
        positions = [((u - 0.5) * side, (v - 0.5) * side, z) for u, v in uv]
        pos = accessor(positions, min=[-side/2, -side/2, z], max=[side/2, side/2, z])
        normal = accessor([(0, 0, -1 if lamp else 1)] * len(uv))
        attrs = dict(POSITION=pos, NORMAL=normal, TEXCOORD_0=accessor(uv))
        primitives.append(dict(attributes=attrs, material=int(lamp)))
        color = 0 if lamp else ALBEDO
        pbr = dict(baseColorFactor=[color, color, color, 1], metallicFactor=0, roughnessFactor=1)
        m = dict(pbrMetallicRoughness=pbr, doubleSided=True,
                 extensions={"KHR_materials_specular": {"specularFactor": 0}})
        if lamp:
            m["emissiveFactor"] = [1, 1, 1]
            if mapped:
                m["emissiveTexture"] = dict(index=0)
        materials.append(m)
    doc = dict(asset=dict(version="2.0"), scene=0, nodes=[dict(mesh=0)], scenes=[dict(nodes=[0])],
               extensionsUsed=["KHR_materials_specular"], meshes=[dict(primitives=primitives)],
               materials=materials, accessors=accessors, bufferViews=views)
    if mapped:
        doc.update(textures=[dict(source=0)], images=[dict(bufferView=view(texture()), mimeType="image/png")])
    doc["buffers"] = [dict(byteLength=len(binary))]
    text = json.dumps(doc, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    binary.extend(bytes(-len(binary) % 4))
    return (struct.pack("<4sII", b"glTF", 2, 28 + len(text) + len(binary))
            + struct.pack("<I4s", len(text), b"JSON") + text
            + struct.pack("<I4s", len(binary), b"BIN\0") + binary)


def reference():
    import numpy as np
    # Parallel plates: cos(theta1)*cos(theta2)/r² = 4/r⁴. Average the pixel
    # centers over the central half of the receiver using product quadrature.
    u, w = np.polynomial.legendre.leggauss(16)
    q = ((np.arange(SIZE//4, 3*SIZE//4) + 0.5) * 2 / SIZE - 1) * math.tan(math.radians(FOV / 2))
    d = (q[:, None] - u[None, :] * 0.25) ** 2
    return (ALBEDO / math.pi * 0.25**2 * np.einsum("xyij,i,j->xy",
            4 / (4 + d[:, None, :, None] + d[None, :, None, :]) ** 2, w, w))


def check(folder):
    import numpy as np
    import OpenEXR
    rec = json.loads((folder / "result.json").read_text(encoding="utf-8"))
    settings = dict(eye=[0, 0, 1], target=[0, 0, 0], vertical_fov=FOV, size=[SIZE, SIZE],
                    uniform_sky=0, approx=0, bounce_cap=2, fast_bounce=False,
                    linear="native-path-mean-before-reconstruction")
    if any(rec[k] != v for k, v in settings.items()):
        raise ValueError(f"{folder}: lighting, camera or transport mismatch")
    def region(name):
        a = OpenEXR.File(str(folder / (name + ".exr"))).channels()["RGB"].pixels
        return a[SIZE//4:3*SIZE//4, SIZE//4:3*SIZE//4, :].astype(float)
    ref = reference()
    obs = region("sample-mean")
    variance = region("sample-variance")
    delta = obs - ref[:, :, None]
    bias = obs.mean() / ref.mean() - 1
    rmse = np.sqrt(np.mean(delta**2)) / ref.mean()
    print(folder.name, "spp", rec["frames"], "expected", round(ref.mean(), 7),
          "observed", round(obs.mean(), 7), "bias %", round(bias * 100, 3),
          "NRMSE %", round(rmse * 100, 3), "raw variance", round(variance.mean(), 9))
    return abs(bias) < 0.01 and np.isfinite(variance).all()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("generate").add_argument("root", type=Path)
    sub.add_parser("check").add_argument("runs", type=Path, nargs="+")
    args = p.parse_args()
    if args.cmd == "check":
        if not all([check(f) for f in args.runs]):
            raise SystemExit("Mean radiance outside 1% tolerance or nonfinite variance")
        return
    args.root.mkdir(parents=True, exist_ok=False)
    print("$env:THREERT_APPROX=0; $env:THREERT_CACHE=0; $env:THREERT_LIGHT_REUSE=0; "
          "$env:THREERT_INDIRECT_REUSE=0; $env:THREERT_SEED=24301")
    for mode in ("panel", "mapped"):
        path = args.root / (mode + ".glb")
        path.write_bytes(build(mode == "mapped"))
        print(f"& ./target/release/rayweft-view.exe --render '{path}' '{args.root}' {mode} "
              f"--width {SIZE} --height {SIZE} --eye 0 0 1 --target 0 0 0 --vertical-fov {FOV} "
              "--uniform-sky 0 --no-fast-bounce --bounce-cap 2 --sample-stats --frames 256")


if __name__ == "__main__":
    main()
