"""固定一份线性 Film，比较整图引导降噪和分离镜面分量。仅实验用。"""
import argparse
import json
from pathlib import Path
import subprocess

import numpy as np
import OpenEXR
from PIL import Image


def rgb(path):
    a = OpenEXR.File(str(path)).channels()["RGB"].pixels.astype(np.float32)
    if not np.isfinite(a).all():
        raise ValueError(path)
    return a


def write(path, a):
    OpenEXR.File({}, {"RGB":np.ascontiguousarray(a)}).write(str(path))


def display(a, gain):
    y = np.maximum(0, a @ [0.2126,0.7152,0.0722]) * gain
    v = np.clip(a * (gain * (1+y/9) / (1+y))[:,:,None], 0, 1)
    return np.where(v <= 0.0031308, v*12.92, 1.055*v**(1/2.4)-0.055)


def split(source, out, exe):
    out.mkdir(parents=True, exist_ok=False)
    raw = rgb(source / "sample-mean.exr")
    spec = rgb(source / "specular.exr")
    base = rgb(source / "diffuse.exr") + rgb(source / "direct.exr")
    emission = rgb(source / "emission.exr")
    residual = np.linalg.norm(raw-base-spec-emission)/np.linalg.norm(raw)
    if not residual < 1e-4:
        raise ValueError(f"分量无法重构均值：{residual}")
    print("relative closure", residual, flush=True)
    write(out/"base.exr", base)
    write(out/"spec.exr", spec)
    # 使用同一组 GPU 引导；保留直接可见的自发光，避免跨灯具轮廓滤波。
    for guide in ["guide-albedo.exr", "guide-normal.exr"]:
        (out/guide).hardlink_to(source/guide)
    layers = {}
    for name, guided in [("base",True),("spec",True),("spec",False)]:
        dest = out / (name + ("-guided" if guided else "-color"))
        cmd = [str(exe.resolve()),"--develop"] + (["--guides"] if guided else [])
        subprocess.run(cmd+[str(out/(name+".exr")),str(dest)],check=True)
        layers[dest.name] = rgb(dest/"denoised.exr")
    for variant in ["guided","color"]:
        merged = layers["base-guided"] + layers["spec-"+variant] + emission
        write(out/(variant+".exr"),merged)


def transport(args):
    # emission 也包含经过镜面链看到的发光体。与高光同时去噪，避免将稀疏亮点原样加回。
    root = args.out
    source = args.source
    combined = root/"reflected.exr"
    if combined.exists():
        raise FileExistsError(combined)
    write(combined, rgb(source/"specular.exr")+rgb(source/"emission.exr"))
    base = rgb(root/"base-guided/denoised.exr")
    for name, flags in [("reflect-guided",["--guides"]),("reflect-color",[])]:
        dest = root/name
        subprocess.run([str(args.exe.resolve()),"--develop",*flags,str(combined),str(dest)],check=True)
        write(root/(name+".exr"),base+rgb(dest/"denoised.exr"))


def evaluate(args):
    load = lambda d: json.loads((d/"result.json").read_text(encoding="utf8"))
    job,ref = load(args.source),load(args.reference)
    for key in ("eye","target","size","vertical_fov","light_rig","approx","bounce_cap","transport","fast_bounce","sample_interfaces","transmission_budget","aperture","surfaces"):
        if job.get(key)!=ref.get(key):
            raise ValueError(f"不同的渲染设置：{key}")
    if job["seed"]==ref["seed"] or job["frames"]>=ref["frames"]:
        raise ValueError("参考需不同种子且更多帧")
    gain = json.loads((args.joint/"develop.json").read_text())["gain"]
    target = rgb(args.reference/"sample-mean.exr")
    view = display(target, gain)
    height,width = view.shape[:2]
    result = {"gain":gain,"frames":[job["frames"],ref["frames"]],"seed":[job["seed"],ref["seed"]],"errors":{}}
    cases = [("raw",args.source/"sample-mean.exr"),("joint",args.joint/"denoised.exr")]
    cases += [(name,args.out/(name+".exr")) for name in ("guided","color","reflect-guided","reflect-color")]
    for label,path in cases:
        a = rgb(path)
        if a.shape!=target.shape:
            raise ValueError(path)
        vis = display(a,gain)
        diff = vis-view
        err = a.astype(np.float64)-target
        result["errors"][label]={}
        for roi in [f"full:0,0,{width},{height}",*args.roi]:
            tag, coords = roi.split(":")
            x,y,w,h = map(int,coords.split(","))
            if not (0<=x<x+w<=width and 0<=y<y+h<=height):
                raise ValueError(roi)
            r = np.s_[y:y+h,x:x+w]
            scores = {"xywh":[x,y,w,h],"linear_rmse":float(np.sqrt(np.mean(err[r]**2))),
                      "display_rmse":float(np.sqrt(np.mean(diff[r]**2))),
                      "display_mae":float(np.mean(abs(diff[r])))}
            result["errors"][label][tag]=scores
        Image.fromarray(np.rint(vis*255).astype(np.uint8)).save(args.out/(label+".png"))
    print(json.dumps({k:[round(s["display_rmse"],5) for s in v.values()] for k,v in result["errors"].items()}))
    (args.out/"scores.json").write_text(json.dumps(result,indent=2))


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    for key in ("source","out"):
        parser.add_argument("--"+key,type=Path,required=True)
    parser.add_argument("--exe",type=Path,default=Path("target/release/rayweft-view.exe"))
    parser.add_argument("--reference",type=Path)
    parser.add_argument("--joint",type=Path)
    parser.add_argument("--roi",action="append",default=[])
    args=parser.parse_args()
    if args.reference is None:
        split(args.source,args.out,args.exe)
        transport(args)
    elif args.joint is None:
        parser.error("评估需指定 --joint")
    else:
        evaluate(args)
