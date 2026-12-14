"""同一球面、同一透射材质，独立斯涅尔定律验证薄片与实体的非对称光条投影。"""
import argparse
import json
from pathlib import Path
import subprocess

import numpy as np
import OpenEXR
import trimesh
from PIL import Image

W, H = 1920, 1080
FOV = 34
BANDS = [(-1.08, -0.87), (-0.41, -0.25), (0.18, 0.49), (0.69, 0.80)]


def fixture(out, solid):
    mesh = trimesh.creation.icosphere(subdivisions=6, radius=1)
    attrs, views, meshes = [], [], []
    data = bytearray()

    def add(a, kind):
        k = len(views)
        a = np.ascontiguousarray(a, dtype="<u4" if kind == "SCALAR" else "<f4")
        views.append(dict(buffer=0, byteOffset=len(data), byteLength=a.nbytes))
        data.extend(a.tobytes())
        attrs.append(dict(bufferView=k, componentType=5125 if kind == "SCALAR" else 5126,
                          count=len(a), type=kind, min=np.atleast_1d(a.min(0)).tolist(),
                          max=np.atleast_1d(a.max(0)).tolist()))
        return k

    def primitive(pos, normal, indices, material):
        fields = dict(POSITION=add(pos,"VEC3"), NORMAL=add(normal,"VEC3"))
        meshes.append(dict(primitives=[dict(attributes=fields, indices=add(indices,"SCALAR"),material=material)]))

    primitive(mesh.vertices, mesh.vertices, mesh.faces.ravel(), 0)
    for lo, hi in BANDS:
        primitive([[lo,-8,-4],[hi,-8,-4],[hi,8,-4],[lo,8,-4]], [[0,0,1]]*4, [0,1,2,0,2,3], 1)
    ext = {"KHR_materials_transmission":{"transmissionFactor":1}}
    if solid:
        ext["KHR_materials_volume"] = {"thicknessFactor":2}
    glass = dict(doubleSided=True, pbrMetallicRoughness=dict(metallicFactor=0,roughnessFactor=0),extensions=ext)
    light = dict(emissiveFactor=[1,1,1],pbrMetallicRoughness=dict(metallicFactor=0,baseColorFactor=[0,0,0,1]))
    model = out / ("solid.gltf" if solid else "thin.gltf")
    buf = model.with_suffix(".bin")
    buf.write_bytes(data)
    scene = dict(asset=dict(version="2.0"), extensionsUsed=list(ext), meshes=meshes,
                 buffers=[dict(byteLength=len(data),uri=buf.name)],bufferViews=views,accessors=attrs,
                 materials=[glass,light],nodes=[dict(mesh=i) for i in range(len(meshes))],
                 scenes=[dict(nodes=list(range(len(meshes))))],scene=0)
    model.write_text(json.dumps(scene))
    return model


def reference(solid):
    # 只取中央水平截线。解析单位圆上的前后两个交点，不使用 GPU 的网格和法线。
    u = (np.arange(W)+0.5-W/2) * np.tan(np.deg2rad(FOV/2)) / (H/2)
    x = 8*u
    if solid:
        v = np.stack([u, -np.ones(W)],axis=1)
        v /= np.linalg.norm(v,axis=1,keepdims=True)
        p = np.broadcast_to([0.,4.],v.shape)
        dot = lambda a,b: np.sum(a*b,axis=1,keepdims=True)
        for eta,sign in [(1/1.5,-1),(1.5,1)]:
            b = dot(p,v)
            p = p+v*(-b+sign*np.sqrt(np.maximum(0,b*b-dot(p,p)+1)))
            n = -sign*p
            c = -dot(v,n)
            v = eta*v+(eta*c-np.sqrt(np.maximum(0,1-eta**2*(1-c*c))))*n
        x = p[:,0]+v[:,0]*(-4-p[:,1])/v[:,1]
    return np.logical_or.reduce([(lo<x)&(x<hi) for lo,hi in BANDS])


def edges(line):
    return np.flatnonzero(line[1:] != line[:-1])+1


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out",type=Path,required=True)
    ap.add_argument("--exe",type=Path,default=Path("target/release/rayweft-view.exe"))
    ap.add_argument("--measure-only",action="store_true")
    args = ap.parse_args()
    if not args.measure_only:
        args.out.mkdir(parents=True,exist_ok=False)
    valid = True
    for solid in [False,True]:
        name = "solid" if solid else "thin"
        if not args.measure_only:
            model = fixture(args.out,solid)
            cmd = [str(args.exe.resolve()),"--render",str(model),str(args.out),name]
            cmd += f"--eye 0 0 4 --target 0 0 0 --vertical-fov {FOV} --width {W} --height {H}".split()
            cmd += "--uniform-sky 0 --frames 32 --bounce-cap 8 --sample-interfaces --transmission-budget 8 --sample-stats --no-fast-bounce".split()
            subprocess.run(cmd,check=True)
        rgb = OpenEXR.File(str(args.out/name/"sample-mean.exr")).channels()["RGB"].pixels
        if rgb.shape != (H,W,3) or not np.isfinite(rgb).all():
            raise ValueError(name)
        Image.fromarray((255*np.clip(rgb,0,1)**(1/2.2)).astype(np.uint8)).save(args.out/(name+".png"))
        # 单位球在距离 4 处的投影半径为焦距 / sqrt(15)。取半径的 90%，覆盖全部光条。
        radius = int(0.9*(H/2)/np.tan(np.deg2rad(FOV/2))/np.sqrt(15))
        roi = slice(W//2-radius,W//2+radius)
        line = rgb[H//2-6:H//2+6,roi,0].mean(0)
        pred = reference(solid)[roi]
        a,b = edges(line>0.45),edges(pred)
        print(name,"GPU",a,"Snell",b,"mean",line[pred].mean(),flush=True)
        valid &= len(b)==8 and len(a)==len(b) and np.max(abs(a-b))<=2
    if not valid:
        raise ValueError("光条边缘与解析投影不符")


if __name__ == "__main__":
    main()
