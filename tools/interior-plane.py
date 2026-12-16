"""单平面两点折射参考。长度米，J 把灯的辐射强度转换为接收点垂直于射线的辐照度。
只支持位于无限平面两侧的均匀无损介质；未含遮挡、吸收或相函数。
"""
from math import hypot, sqrt, isfinite
from typing import NamedTuple

import numpy as np


class Connection(NamedTuple):
    offset: float  # 接收点垂足到折射点的距离
    receiver_length: float
    light_length: float
    jacobian: float  # sr/m²，尚未乘菲涅尔透射率
    transmission: float


def connect(a, b, rho, nr, nl):
    """a,b 分别为接收点和灯到平面的距离，rho 为两垂足间距。"""
    if not all(map(isfinite, (a, b, rho, nr, nl))) or min(a,b,nr,nl) <= 0 or rho < 0:
        raise ValueError("需要有限的正距离和折射率，切向距离非负")
    # 驻光程：nr*hypot(a,u)+nl*hypot(b,rho-u) 严格凸。
    lo, hi = 0., rho
    for _ in range(64):
        u = (lo+hi)/2
        if nr*u/hypot(a,u) < nl*(rho-u)/hypot(b,rho-u):
            lo = u
        else:
            hi = u
    u = (lo+hi)/2
    dr, dl = hypot(a,u), hypot(b,rho-u)
    cr, cl = a/dr, b/dl
    # p = n*sin(theta)；rho/p 与 d(rho)/dp 分别给出方位、径向扩展。
    # dΩ_l = p dp dφ / (nl² cl)，dA_perp = cr rho d(rho) dφ。
    # 使用 rho/p 的解析延拓，轴上不出现 0/0。
    spread = dr/nr + dl/nl
    slope = dr/(nr*cr**2) + dl/(nl*cl**2)
    jac = 1/(nl**2 * cl * cr * spread * slope)
    rs = (nl*cl-nr*cr)/(nl*cl+nr*cr)
    rp = (nr*cl-nl*cr)/(nr*cl+nl*cr)
    return Connection(u, dr, dl, jac, 1-(rs*rs+rp*rp)/2)


def bundle(a, b, rho, nr, nl, solution, step=1e-5):
    # 独立前向追迹：从点灯沿两个正交角向扰动，在接收点法截面量光束面积。
    lamp = np.array([rho, 0., b])
    receiver = np.array([0., 0., -a])
    center = np.array([solution.offset, 0., 0.])
    launch = (center-lamp)/np.linalg.norm(center-lamp)
    axis = (receiver-center)/np.linalg.norm(receiver-center)
    def land(ray):
        ray = ray/np.linalg.norm(ray)
        q = lamp - b/ray[2]*ray
        xy = ray[:2]*(nl/nr)
        if xy @ xy >= 1:
            raise ValueError("扰动光线发生全反射，需减小角步长")
        out = np.array([*xy, -sqrt(1-xy @ xy)])
        return q + out*((receiver-q) @ axis)/(out @ axis)
    assert np.linalg.norm(land(launch)-receiver) < 1e-10*(a+b+rho)
    y = np.array([0.,1.,0.])
    dx, dy = [(land(launch+step*t)-land(launch-step*t))/(2*step)
              for t in (y, np.cross(launch,y))]
    return 1/np.linalg.norm(np.cross(dx,dy))


def test_reference():
    errors = []
    for nr, nl in [(1.,1.), (1.5,1.), (1.,1.5), (1.333,1.52)]:
        for a,b in [(.01,2.), (1.,.5), (3.,.02)]:
            for rho in (0., .001, .6, 3.):
                c = connect(a,b,rho,nr,nl)
                rev = connect(b,a,rho,nl,nr)
                assert abs(c.offset+rev.offset-rho) < 1e-12
                assert abs(c.transmission-rev.transmission) < 1e-11
                assert abs(c.jacobian*nl**2/(rev.jacobian*nr**2)-1) < 1e-10
                if nr == nl:
                    assert abs(c.jacobian*((a+b)**2+rho**2)-1) < 1e-12
                if rho == 0:
                    assert abs(c.jacobian*(b+a*nl/nr)**2-1) < 1e-12
                errors.append(abs(bundle(a,b,rho,nr,nl,c,1e-7)/c.jacobian-1))
    print(len(errors), "cases; max relative bundle error", max(errors))
    assert max(errors) < 1e-5


if __name__ == "__main__":
    test_reference()
    print(connect(1., .5, .6, 1.5, 1.))
