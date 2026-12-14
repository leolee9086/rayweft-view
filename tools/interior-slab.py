"""检验实体平板的平移不变性。输入为单位天空，参考含双面无限次内反射。"""
import argparse
import json
import subprocess
from pathlib import Path

import numpy as np
import OpenEXR
import trimesh


def slab(root, thickness):
    mesh = trimesh.creation.box(extents=[2, 2, thickness])
    assert mesh.is_volume
    # 按面拆顶点，避免平滑法线改变平板的折射方向。
    pos = mesh.triangles.reshape(-1, 3).astype("<f4")
    normals = np.repeat(mesh.face_normals, 3, axis=0).astype("<f4")
    idx = np.arange(len(pos), dtype="<u4")
    data = bytearray()
    views, accessors = [], []
    for arr in (pos, normals, idx):
        views.append(dict(buffer=0, byteOffset=len(data), byteLength=arr.nbytes))
        data.extend(arr.tobytes())
        accessors.append(dict(bufferView=len(views)-1, count=len(arr),
                              type="SCALAR" if arr is idx else "VEC3",
                              componentType=5125 if arr is idx else 5126))
    accessors[0].update(min=pos.min(0).tolist(), max=pos.max(0).tolist())
    (root / "slab.bin").write_bytes(data)
    ext = {"KHR_materials_volume": dict(thicknessFactor=thickness),
           "KHR_materials_transmission": dict(transmissionFactor=1),
           "KHR_materials_ior": dict(ior=1.5),
           "RAYWEFT_interior": dict(absorption=[0, 100, 300], scattering=[0]*3, g=0, priority=1)}
    mat = dict(doubleSided=True, extensions=ext,
               pbrMetallicRoughness=dict(metallicFactor=0, roughnessFactor=0))
    prim = dict(attributes=dict(POSITION=0, NORMAL=1), indices=2, material=0)
    return dict(asset=dict(version="2.0"), extensionsUsed=list(ext), scene=0,
                scenes=[dict(nodes=[0])], meshes=[dict(primitives=[prim])], materials=[mat],
                accessors=accessors, bufferViews=views, buffers=[dict(uri="slab.bin", byteLength=len(data))])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--angle", type=int, choices=[0, 45, 60], default=0, help="相机主轴与平板法向夹角（度）")
    args = parser.parse_args()
    angle = np.deg2rad(args.angle)
    root = args.out
    root.mkdir(parents=True, exist_ok=False)
    thickness = 0.004
    model = slab(root, thickness)
    # 在各像素中心独立积分：斯涅尔折射、非偏振菲涅耳、斜程吸收。
    # 两侧辐亮度相同，入口反射 R，余下逐程贡献 (1-R)^2 T (RT)^k。
    xy = ((np.arange(256)+0.5)/128-1)*np.tan(np.deg2rad(2.5))
    ci = (np.cos(angle)+xy[None, :]*np.sin(angle))/np.sqrt(1+xy[:, None]**2+xy[None, :]**2)
    n = 1.5
    ct = np.sqrt(1-(1-ci**2)/n**2)
    rs = ((ci-n*ct)/(ci+n*ct))**2
    rp = ((n*ci-ct)/(n*ci+ct))**2
    r = ((rs+rp)/2)[..., None]
    t = np.exp(-thickness*np.array([0, 100, 300])/ct[..., None])
    expected = (r + (1-r)**2*t/(1-r*t)).mean(axis=(0, 1))
    print("reference", expected, flush=True)
    means = []
    for name, x, z in [("origin",0,0), ("lateral",100,0), ("axial",0,100)]:
        model["nodes"] = [dict(mesh=0, translation=[x,0,z])]
        path = root / (name+".gltf")
        path.write_text(json.dumps(model), encoding="utf-8")
        cmd = [str(args.exe), "--render", str(path), str(root), name,
               "--eye", str(x+2*np.sin(angle)), "0", str(z+2*np.cos(angle)),
               "--target", str(x), "0", str(z)]
        cmd += "--vertical-fov 5 --width 256 --height 256 --frames 64 --uniform-sky 1".split()
        cmd += " --bounce-cap 8 --transmission-budget 16 --sample-interfaces --sample-stats --no-fast-bounce".split()
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
        with OpenEXR.File(str(root/name/"sample-mean.exr")) as image:
            rgb = image.channels()["RGB"].pixels
            assert rgb.shape == (256,256,3) and np.isfinite(rgb).all()
            means.append(rgb.mean(axis=(0,1), dtype=float))
        print("slab", name, means[-1], flush=True)
    error = np.max(np.abs(np.array(means)-expected))
    shift = np.max(np.ptp(means, axis=0))
    print("max_error", error, "shift", shift, flush=True)
    if max(error, shift) > 0.002:
        raise SystemExit("实体平板能量或平移不变性不合格")


if __name__ == "__main__":
    main()
