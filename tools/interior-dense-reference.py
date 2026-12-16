"""等折射率 2 m 立方体的独立多次散射参考；无光源采样、无轮盘、无渲染器依赖。"""
import numpy as np


def batch(rng, count):
    # 在入射面 z=1 初始化针孔视锥。仅按散射系数抽距离，吸收沿路径解析积分。
    d = np.column_stack((rng.uniform(-1, 1, (count, 2))*np.tan(np.deg2rad(2.5)), -np.ones(count)))
    p = d*3 + [0, 0, 4]
    d /= np.linalg.norm(d, axis=1)[:, None]
    length = np.zeros(count)
    total = np.zeros(3)
    g = 0.4
    while len(p):
        flight = rng.exponential(1/5, len(p))
        wall = np.min((np.copysign(1., d)-p)/d, axis=1)
        t = (.65-p[:, 0])/d[:, 0]
        inside = np.max(np.abs(p[:, 1:]+t[:, None]*d[:, 1:]), axis=1) <= .3
        hit = (t > 0) & (t < np.minimum(wall, flight)) & inside
        total += np.exp(-(length[hit]+t[hit])[:, None]*[.2, .5, 1.]).sum(0)
        keep = (flight < wall) & ~hit
        length = length[keep] + flight[keep]
        p = p[keep] + flight[keep, None]*d[keep]
        d = d[keep]
        # HG 逆变换；将独立高斯向量投影到切平面产生均匀方位。
        mu = (1+g*g-((1-g*g)/(1-g+2*g*rng.random(len(p))))**2)/(2*g)
        tangent = rng.normal(size=d.shape)
        tangent -= np.sum(tangent*d, axis=1)[:, None]*d
        tangent /= np.linalg.norm(tangent, axis=1)[:, None]
        d = mu[:, None]*d + np.sqrt(np.maximum(0, 1-mu*mu))[:, None]*tangent
    return total/count


if __name__ == "__main__":
    rng = np.random.default_rng(119)
    values = np.array([batch(rng, 65536) for _ in range(32)])
    print("RGB", values.mean(0), "SE", values.std(0, ddof=1)/np.sqrt(len(values)))
