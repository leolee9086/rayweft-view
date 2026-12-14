"""从同帧交叉矩归因亮度方差，不将相关帧的波动解释为独立均值误差。"""
import argparse
import json
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--roi", action="append", default=[], help="名称:x,y,宽,高")
    args = parser.parse_args()

    def read(name):
        data = OpenEXR.File(str(args.job / (name + ".exr"))).channels()["RGB"].pixels
        if not np.isfinite(data).all():
            raise ValueError(name)
        return data.astype(np.float64)

    dse = read("cov-diffuse-specular-emission")
    aux = read("cov-direct-variance-residual")
    parts = np.dstack([dse, aux[:, :, 0]])
    total = aux[:, :, 1]
    height, width = total.shape
    residual = np.abs(total - parts.sum(axis=2)).sum() / max(abs(total).sum(),1e-30)
    if residual > 1e-4:
        raise ValueError(f"方差未闭合：{residual}")
    report = {"relative_l1_residual": float(residual), "regions": {}}
    for region in [f"full:0,0,{width},{height}", *args.roi]:
        name, box = region.split(":")
        x,y,w,h = map(int,box.split(","))
        if not (0 <= x < x+w <= width and 0 <= y < y+h <= height):
            raise ValueError(region)
        roi = np.s_[y:y+h,x:x+w]
        v = total[roi]
        summed = parts[roi].sum(axis=(0,1))
        fractions = (summed/v.sum()).tolist() if v.sum()>0 else None
        report["regions"][name] = {"xywh":[x,y,w,h],"mean_variance":float(v.mean()),
            "median_variance":float(np.median(v)),"DSED":fractions}
        print(name, fractions)
    # 对数映射只用于查看亮度波动，以固定色相显示最大贡献项。
    palette = np.array([[52,210,120],[64,152,255],[255,160,45],[234,84,222]])
    p = np.maximum(total,0)
    scale = max(float(np.quantile(p,0.995)),1e-20)
    intensity = np.log1p(1e5*p/scale)/np.log1p(1e5)
    heat = palette[parts.argmax(axis=2)] * np.clip(intensity,0,1)[:,:,None]
    args.out.mkdir(parents=True,exist_ok=False)
    Image.fromarray(np.rint(heat).astype(np.uint8)).save(args.out/"dominant.png")
    (args.out/"regions.json").write_text(json.dumps(report,indent=2),encoding="utf8")
    print("relative L1",residual)


if __name__ == "__main__":
    main()
