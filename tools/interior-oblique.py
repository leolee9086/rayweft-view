"""先执行 interior-receiver.py DIR --sun，再执行本脚本 DIR，复用标定室几何。"""
import copy, json, subprocess, sys
from pathlib import Path
import numpy as np

def render(root, panes):
    slope = .4
    half = np.arctan(slope)/2
    rig = root/"oblique.json"
    rig.write_text(json.dumps(dict(graph=[dict(type="DirectionalLight", irradiance=1, angularSize=0,
        castShadow=True, rotation=[0, np.sin(half), 0, np.cos(half)])])))
    for name in ("bare", "glass"):
        s = json.loads((root/(name+".gltf")).read_text())
        # 黑板前平面 z=2.1，左边缘 x=.04。裸窗投影 x=.04-4.1*.4=-1.6。
        mesh = copy.deepcopy(s["meshes"][0])
        mesh["primitives"][0]["material"] = 2
        s["scenes"][0]["nodes"].append(len(s["nodes"]))
        s["nodes"].append(dict(mesh=len(s["meshes"]),translation=[1.04,1.5,2.103]))
        s["meshes"].append(mesh)
        # 每片独立实例，6 毫米玻璃之间留 12 毫米空气。
        if name == "glass":
            for i in range(1, panes):
                pane = copy.deepcopy(s["nodes"][0])
                pane["translation"][2] += .018*i
                s["scenes"][0]["nodes"].append(len(s["nodes"]))
                s["nodes"].append(pane)
        model = root/("wide-"+name+".gltf")
        model.write_text(json.dumps(s))
        cmd = ["target/release/rayweft-view.exe", "--light-rig", rig, root, "--render", model, root, "wide-"+name]
        cmd += "--eye -1.6 1.5 -1.75 --target -1.6 1.5 -2 --vertical-fov 5 --width 192 --height 128 --tile 192".split()
        cmd += "--frames 128 --sample-interfaces --no-fast-bounce --bounce-cap 8 --transmission-budget 16".split()
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)


def edge(rgb):
    line = rgb.mean(axis=0)
    plateau = line[:24].mean(axis=0)
    return (line[:,0]/plateau[0]).sum()-96, plateau

def compare(bare, glass, panes):
    x0, b = edge(bare)
    x1, a = edge(glass)
    shift = (x1-x0)*250*np.tan(np.deg2rad(2.5))/64
    s = .4
    expected = panes*6*(s-s/np.sqrt(2.25+1.25*s*s))
    ci = 1/np.sqrt(1+s*s)
    ct = np.sqrt(1-(1-ci**2)/2.25)
    f = .5*(((ci-1.5*ct)/(ci+1.5*ct))**2+((1.5*ci-ct)/(1.5*ci+ct))**2)
    t = ((1-f)**2*np.exp(-np.array([0,.6,1.8])/ct))**panes
    print("pixels",x0,x1,"mm",shift,expected,"RGB",a/b,t)
    assert abs(shift-expected)<.02 and np.max(np.abs(a/b-t))<.01


if __name__ == "__main__":
    import OpenEXR
    root = Path(sys.argv[1])
    panes = int(sys.argv[2]) if len(sys.argv)>2 else 1
    if panes not in (1,2,3):
        raise SystemExit("用法：interior-oblique.py DIR [1|2|3]")
    render(root, panes)
    images = []
    for name in ("wide-bare", "wide-glass"):
        with OpenEXR.File(str(root/name/"linear.exr")) as image:
            images.append(image.channels()["RGB"].pixels.astype(float))
    compare(*images, panes=panes)
