"""标定室裸窗、玻璃、遮挡和高消光极限；报告线性接收值，不把直接照度近似当作多跳真值。"""
import json
import runpy
import subprocess
import sys
from pathlib import Path

import numpy as np
import OpenEXR

tools = Path(__file__).parent
slab = runpy.run_path(str(tools/"interior-slab.py"))["slab"]
geometry = runpy.run_path(str(tools/"window-lab.py"))["geometry"]


def room(root, sun=False):
    if sun:
        rig = root / "sun.json"
        rig.write_text(json.dumps(dict(graph=[dict(type="DirectionalLight", irradiance=1, angularSize=0, castShadow=True)])))
    # 窗外 1 cm 放置大于窗洞的封闭实体，避免墙和玻璃同距。
    s = slab(root, .006)
    s["nodes"] = [dict(mesh=0, translation=[0,1.5,2.013], scale=[1.1,1,1])]
    for level in (.5, 0.):
        s["materials"].append(dict(doubleSided=True, pbrMetallicRoughness=dict(
            baseColorFactor=[level,level,level,1], metallicFactor=int(level==0), roughnessFactor=1)))
    data = bytearray()
    for i, (face, normal) in enumerate(geometry("window")):
        start = len(s["accessors"])
        for arr in (np.array(face, dtype="<f4"), np.tile(np.array(normal,dtype="<f4"),(len(face),1))):
            s["bufferViews"].append(dict(buffer=1,byteOffset=len(data),byteLength=arr.nbytes))
            s["accessors"].append(dict(bufferView=len(s["bufferViews"])-1,count=len(arr),componentType=5126,
                                       type="VEC3",min=arr.min(0).tolist(),max=arr.max(0).tolist()))
            data.extend(arr.tobytes())
        prim = dict(attributes=dict(POSITION=start,NORMAL=start+1),material=1 if i==0 else 2)
        s["nodes"].append(dict(mesh=len(s["meshes"])))
        s["meshes"].append(dict(primitives=[prim]))
    (root/"walls.bin").write_bytes(data)
    s["buffers"].append(dict(uri="walls.bin",byteLength=len(data)))
    for name in ("bare", "glass", "opaque", "absorbing"):
        s["meshes"][0]["primitives"][0]["material"] = 2 if name == "opaque" else 0
        if name == "absorbing":
            s["materials"][0]["extensions"]["RAYWEFT_interior"]["absorption"] = [5000]*3
        s["scenes"][0]["nodes"] = list(range(int(name=="bare"),len(s["nodes"])))
        path = root/(name+".gltf")
        path.write_text(json.dumps(s))
        cmd = ["target/release/rayweft-view.exe", "--render", path, root, name]
        cmd += "--eye 0 1.5 0 --target 0 1.5 -2 --vertical-fov 60 --width 192 --height 128 --tile 192".split()
        if sun:
            cmd[1:1] = ["--light-rig", rig, root]
            cmd += ["--frames", "128"]
        else:
            cmd += "--frames 1024 --uniform-sky 1".split()
        cmd += "--sample-interfaces --no-fast-bounce --bounce-cap 8 --transmission-budget 16".split()
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)


def reference(col):
    # 理想朗伯接收面直接照度比，不包括真实 BRDF、回返光及室内多跳。
    ys,xs = np.mgrid[48:80:4, col:col+32:4]
    scale = 2*np.tan(np.deg2rad(30))/64
    dx = np.linspace(-1,1,64,endpoint=False)+1/64
    x = (xs.ravel()[:,None,None]+2-96)*scale - dx[None,:,None]
    y = (ys.ravel()[:,None,None]+2-64)*scale - .75*dx[None,None,:]
    ci = 4/np.sqrt(16+x*x+y*y)
    ct = np.sqrt(1-(1-ci*ci)/2.25)
    r = .5*(((ci-1.5*ct)/(ci+1.5*ct))**2+((1.5*ci-ct)/(1.5*ci+ct))**2)
    t = np.exp(-.006*np.array([0,100,300])/ct[...,None])
    direct = (1-r[...,None])**2*t/(1-(r[...,None]*t)**2)
    return np.average(direct.reshape(-1,3),axis=0,weights=ci.ravel()**4)


if __name__ == "__main__":
    root = Path(sys.argv[1])
    root.mkdir(parents=True, exist_ok=False)
    sun = "--sun" in sys.argv[2:]
    room(root, sun)
    for name in ("bare", "glass", "opaque", "absorbing"):
        with OpenEXR.File(str(root/name/"linear.exr")) as image:
            data = image.channels()["RGB"].pixels.astype(float)
        if name == "bare":
            baseline = data
            assert np.isfinite(data).all() and data.mean() > 0
        elif name in ("opaque", "absorbing"):
            # 无内部光源的封闭房间。容差覆盖数字误差，而非经验亮度修正。
            assert np.abs(data).max() < 1e-6, (name, data.max())
        # 方向光仅取完全落在窗孔投影内的中央区域。
        for col in ((80,) if sun else (0,40,80)):
            area = np.s_[48:80,col:col+32]
            ratio = data[area].mean((0,1))/baseline[area].mean((0,1))
            print(name, col, ratio)
            if name == "glass":
                expected = .96**2*np.exp(-np.array([0.,.6,1.8])) if sun else reference(col)
                print("direct only", expected)
                # BRDF、回返光与直接照度模型并不完全相同；拦截百分点级额外直通。
                assert np.max(np.abs(ratio-expected)) < .01, (col, ratio)
