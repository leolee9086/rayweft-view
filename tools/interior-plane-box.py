"""点灯照入 n=1.5 立方体：积分相机正反向菲涅尔反射级数，仅保留一次体散射。"""
import runpy
from pathlib import Path
import numpy as np


def reference(screen=False):
    connect = runpy.run_path(str(Path(__file__).with_name("interior-plane.py")))["connect"]
    result = np.zeros(3)
    nodes, weights = np.polynomial.legendre.leggauss(8)
    depths, wz = np.polynomial.legendre.leggauss(32)
    for i, x in enumerate(nodes*np.tan(np.deg2rad(2.5))):
        for j, y in enumerate(nodes*np.tan(np.deg2rad(2.5))):
            ca = 1/np.sqrt(1+x*x+y*y)
            dx, dy = x*ca/1.5, y*ca/1.5
            cz = np.sqrt(1-dx*dx-dy*dy)
            f = .5*((ca-1.5*cz)**2/(ca+1.5*cz)**2+(1.5*ca-cz)**2/(1.5*ca+cz)**2)
            # 相机从空气入射，辐亮度除以 n²。背面反射后的视线反向。
            for bounce in range(4):
                sign = (-1)**bounce
                # 黑板横跨 y，x=[.799,.801]，上沿 z=.48。向灯下降的光线在远侧最低。
                # 对每条相机射线求刚好越过上沿的深度，分割积分域避免阶跃求积误差。
                cut = -1.
                if screen:
                    lo, hi = 0., 1.
                    for _ in range(36):
                        z = (lo+hi)/2
                        path = (2*bounce+1-sign*z)/cz
                        a = 1-3*x-dx*path
                        rho = np.hypot(-3*y-dy*path, z)
                        c = connect(a, .5, rho, 1.5, 1.)
                        height = z * (1 - (a-.199)*c.offset/(a*rho))
                        if height > .48:
                            hi = z
                        else:
                            lo = z
                    cut = hi
                half = (1-cut)/2
                for z, weight in zip(cut+half*(1+depths), half*wz):
                    path = (2*bounce+1-sign*z)/cz
                    a = 1-3*x-dx*path
                    h = -3*y-dy*path
                    rho = np.hypot(h,z)
                    c = connect(a, .5, rho, 1.5, 1.)
                    cosine = (a*dx+c.offset*(dy*h+sign*cz*z)/rho)/c.receiver_length
                    phase = .84/(4*np.pi*(1.16-.8*cosine)**1.5)
                    tr = np.exp(-np.array([1.004,1.504,2.004])*(path+c.receiver_length))
                    light = 100*c.transmission*c.jacobian
                    result += (weights[i]*weights[j]*weight/4 * (1-f)*f**bounce/2.25
                               * .004/cz * light*phase*tr)
    return result


if __name__ == "__main__":
    import sys
    print(reference(screen="--screen" in sys.argv))
