"""点灯照入 n=1.5 立方体：积分相机正反向菲涅尔反射级数，仅保留一次体散射。"""
import runpy
from pathlib import Path
import numpy as np


def reference():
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
                for z, weight in zip(depths, wz):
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
    print(reference())
