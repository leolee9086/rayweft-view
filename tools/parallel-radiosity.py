"""平行漫反射板参考与逐跳回归。仅供研究，依赖 numpy，不随应用发布。"""
import argparse, subprocess, os, OpenEXR
from pathlib import Path
import json
import numpy as np

def fixture(root):
    verts=[]
    for z,side in [(-1,1),(1,-1)]:
        verts.extend([(side*x,y,z) for x,y in [(-2,-2),(2,-2),(2,2),(-2,-2),(2,2),(-2,2)]])
    (root / "parallel.bin").write_bytes(np.array(verts,dtype="<f4").tobytes())
    mat=dict(extensions=dict(KHR_materials_pbrSpecularGlossiness=dict(diffuseFactor=[0.8,0.8,0.8,1],specularFactor=[0,0,0],glossinessFactor=0)))
    doc=dict(asset=dict(version="2.0"),extensionsUsed=["KHR_materials_pbrSpecularGlossiness"],buffers=[dict(byteLength=144,uri="parallel.bin")],bufferViews=[dict(buffer=0,byteLength=144)],accessors=[dict(bufferView=0,componentType=5126,count=12,type="VEC3",min=[-2,-2,-1],max=[2,2,1])],materials=[mat],meshes=[dict(primitives=[dict(attributes=dict(POSITION=0),material=0)])],nodes=[dict(mesh=0)],scenes=[dict(nodes=[0])],scene=0)
    (root/"parallel.gltf").write_text(json.dumps(doc))

def reference(n):
    # 两板间距 2，同为 0.8 漫反射；零填充避免 FFT 将远侧板边缘绕回。
    # 单位天空占据另一块板未覆盖的投影立体角，首跳 L = ρ(1-F)。
    levels={}
    h=4/n; x=np.fft.fftfreq(n*2)*2*n*h
    kernel=np.fft.rfft2(4*h*h/np.pi/(4+x**2+x[:,None]**2)**2)
    def form(a):return np.fft.irfft2(kernel*np.fft.rfft2(a,s=(2*n,2*n),axes=(0,1)),s=(2*n,2*n),axes=(0,1))[:n,:n]
    direct=0.8*(1-form(np.ones((n,n)))); L=np.zeros_like(direct)
    # 90° 视场，像面覆盖 x,y ∈ [-1,1]
    for i in range(1,17):
        L=direct+0.8*form(L)
        levels[i]=float(L[n//4:3*n//4,n//4:3*n//4].mean())
    return levels

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe",type=Path,default=Path("target/release/rayweft-view.exe"))
    parser.add_argument("--out",type=Path,required=True)
    args=parser.parse_args()
    root=args.out.resolve()
    root.mkdir(parents=True,exist_ok=False)
    fixture(root)
    low,ref=reference(128),reference(256)
    if max(abs(low[i]-ref[i]) for i in ref)>0.00002:
        raise ValueError("参考积分未收敛")
    (root/"reference.json").write_text(json.dumps(ref,indent=2))
    results={}
    for mode,cache,reuse in [("off",0,0),("cache",1,0),("default",1,1)]:
        env=os.environ.copy()
        for k in ["THREERT_CACHE","THREERT_INDIRECT_REUSE","THREERT_ADAPTIVE_INDIRECT","THREERT_APPROX"]:
            env.pop(k,None)
        if not cache: env["THREERT_CACHE"]="0"
        if not reuse: env.update(THREERT_INDIRECT_REUSE="0",THREERT_ADAPTIVE_INDIRECT="0")
        for b in [1,2,4,8]:
            name=f"{mode}-{b}"
            cmd=[str(args.exe.resolve()),"--render",str(root/"parallel.gltf"),str(root),name]
            cmd+=f"--eye 0 0 0 --target 0 0 -1 --vertical-fov 90 --width 96 --height 96 --uniform-sky 1 --frames 512 --bounce-cap {b} --sample-stats --no-fast-bounce".split()
            subprocess.run(cmd,check=True,env=env,stdout=subprocess.DEVNULL)
            meta=json.loads((root/name/"result.json").read_text())["transport"]
            if meta["radiance_cache"] != ("online" if cache else "off"):
                raise ValueError(f"{name} 缓存配置不符 {meta}")
            rgb=OpenEXR.File(str(root/name/"sample-mean.exr")).channels()["RGB"].pixels.astype(np.float64)
            mean=float((rgb @ [0.2126,0.7152,0.0722]).mean())
            # 缓存估计的是后续光照，不应与截断到第二跳的积分比较。
            expected=ref[16 if cache and b>1 else b]
            error=mean/expected-1
            print(name,mean,expected,error,flush=True)
            results[name]=dict(mean=mean,expected=expected,relative_error=error,transport=meta)
            if not np.isfinite(error) or abs(error)>0.01:
                raise ValueError(f"{name}: 亮度偏差 {error}")
    (root/"measurement.json").write_text(json.dumps(results,indent=2))

if __name__=="__main__":
    main()
