"""无窗口核对先导末帧队列和双平板首顶点计数。不要求不同 GPU 都复现时序差异。

从仓库根目录运行，参数为可执行文件、随包剖面示例、新输出目录。依赖同 check_cache_audit。
"""

import json
import os
import struct
import sys
from collections import Counter, defaultdict
from itertools import combinations, product
from pathlib import Path

import numpy as np

from check_cache_audit import Viewer, check, cli, delta, fixture, reject


def pcg(v):
    """ThreeRT a147fe8 的像素相位及空间槽散列；按无符号 32 位回绕。"""
    s = (int(v) * 747796405 + 2891336453) & 0xffffffff
    w = ((s >> ((s >> 28) + 4)) ^ s) * 277803737 & 0xffffffff
    return (w >> 22) ^ w


def read_queue(root, job, result):
    info = result["cache_audit"]["queue"]
    raw = (root / job["name"] / "cache-queue.bin").read_bytes()
    magic, w, h, frame, adaptive, count, words = struct.unpack_from("<8s6I", raw)
    assert magic == b"RWCQUE01" and words == 24 and len(raw) == 32 + 96 * count
    assert [w, h] == result["pilot_size"] and frame + 1 == job["cache_pilot"]
    assert adaptive == int(result["transport"]["adaptive_cache"])
    rows = np.frombuffer(raw, dtype="<u4", offset=32).reshape(-1, words)
    pix, fl = rows[:, 0], rows[:, 1]
    assert (pix < w*h).all() and len(np.unique(pix)) == count
    train, output = (fl & 1) != 0, (fl & 2) != 0
    assert (train | output).all()
    phase = frame * 3 if adaptive else pcg(frame * 16)
    assert np.array_equal(train, (((pix % w >> 3) + 3*(pix // w >> 2) + (phase & 7)) & 7) == 0)
    assert info == dict(format="RWCQUE01", file="cache-queue.bin", trace_size=[w, h], frame=frame,
                        adaptive=bool(adaptive), records=count, training=int(train.sum()),
                        needs_output=int(output.sum()))
    return rows


def panels(root):
    """相机在两板之间朝 -Z。主射线落在下板，只有反射到 +Z 上板的像素能进入队列。"""
    scene = dict(asset={"version": "2.0"}, scene=0, scenes=[dict(nodes=[0])],
                 nodes=[dict(mesh=0)], meshes=[dict(primitives=[])],
                 materials=[dict(doubleSided=True, pbrMetallicRoughness=dict(
                     baseColorFactor=[.6, .6, .6, 1], metallicFactor=0, roughnessFactor=1))],
                 bufferViews=[], accessors=[])
    data = bytearray()

    def vec3(values):
        a = np.array(values, dtype="<f4")
        i = len(scene["accessors"])
        scene["bufferViews"].append(dict(buffer=0, byteOffset=len(data), byteLength=a.nbytes))
        scene["accessors"].append(dict(bufferView=i, componentType=5126, type="VEC3",
                                       count=len(a), min=a.min(0).tolist(), max=a.max(0).tolist()))
        data.extend(a.tobytes())
        return i

    for z, normal in [(0, 1), (1, -1)]:
        corners = [(-1, -1), (1, -1), (1, 1), (-1, -1), (1, 1), (-1, 1)]
        p = vec3([(x, y * normal, z) for x, y in corners])
        n = vec3([(0, 0, normal)] * 6)
        scene["meshes"][0]["primitives"].append(dict(material=0, attributes=dict(POSITION=p, NORMAL=n)))
    scene["buffers"] = [dict(uri="panels.bin", byteLength=len(data))]
    (root / "panels.bin").write_bytes(data)
    path = root / "panels.gltf"
    path.write_text(json.dumps(scene), encoding="utf8")
    return path


def cell(x, y, z, level, upper, adaptive):
    # 两板朝内。自适应为 3 进制法向桶，固定模式为主轴及符号。
    if adaptive:
        direction = 64 | (4 if upper else 22)
        tag = ((level + 64) << 7) | direction
    else:
        tag = ((level + 64) << 3) | (5 if upper else 4)
    home = pcg(x ^ pcg(y ^ pcg(z ^ pcg(tag)))) & ((1 << 18) - 1)
    label = pcg((x * 73856093) ^ (y * 19349663) ^ (z * 83492791) ^ (tag * 2654435761)) | 1
    return home, label


def possible_tags(adaptive):
    # 两板最远 1.5 m，即使乘以上限 1.5，0.02 * 1.5 * 1.5 仍小于最小格宽 1/16 m。
    # 所以基础层恒为 -4。连 select 可能求值却不写入的层也枚举，两侧各留一个格的余量。
    tags = Counter()
    for level, upper in product((-6, -5, -4, -3, -2, 0), (True, False)):
        scale = 1 << -level
        z = scale - 1 if upper else 0  # 法向偏移 1/16 格，远大于坐标舍入误差。
        for x, y in product(range(-scale - 1, scale + 1), repeat=2):
            tags[cell(x, y, z, level, upper, adaptive)[1]] += 1
    return tags


def panel_counts(rows, runs, adaptive):
    """只在首帧、仅两板、上板基础层，按唯一训练像素约束冷补样数。"""
    fl = rows[:, 1]
    assert ((fl & 2) != 0).all() and ((fl & 0x4000) == 0).all()
    assert (((fl >> 8) & 63) == 1).all()
    p = rows[:, 8:11].view("<f4")
    d = rows[:, 12:15].view("<f4")
    assert np.isfinite(p).all() and np.isfinite(d).all()
    assert (np.abs(p[:, :2]) <= 1.00001).all() and np.allclose(p[:, 2], 1, rtol=0, atol=1e-5)
    assert (d[:, 2] > 0).all()
    # 首顶点在上板。训练路径第二顶点若有只在下板，方向桶不同。
    groups = defaultdict(list)
    for row, (x, y) in zip(rows, np.floor(p[:, :2] * 16).astype(int).tolist(), strict=True):
        groups[x, y].append((int(row[0]), bool(row[1] & 1)))
    labels = possible_tags(adaptive)
    snapshots = [a for _, a, _ in runs]
    keys = np.stack([a[:, 0] for a in snapshots])
    hist = np.stack([a[:, 4].view("<f4") for a in snapshots])
    # 新建单帧：自适应模式的动态灯光短上限至多 24，先排除它。每帧每槽最多 255。
    assert (hist == np.floor(hist)).all() and (hist >= 0).all() and (hist <= 255).all()
    if adaptive:
        assert (hist.max(axis=1) > 24).all()
    # 空邻域包括整个环绕探测窗口；另排除任何一次出现重复标签的候选。
    occupied = (keys != 0).any(axis=0)
    duplicates = set()
    for k in keys:
        tags, counts = np.unique(k, return_counts=True)
        duplicates.update(tags[counts > 1].tolist())
    stats = Counter()
    examples = []
    for (x, y), members in sorted(groups.items()):
        slot, tag = cell(x, y, 15, -4, True, adaptive)
        if labels[tag] != 1 or tag in duplicates:
            continue
        trainers = [i for i, train in members if train]
        if not trainers:
            # 没有训练者的上板基础格，即使有冷像素，也不应被登记。
            assert not (keys[:, (slot + np.arange(8)) % len(occupied)] == tag).any()
            stats["cold_only"] += 1
            continue
        if any(occupied[(slot + j) % len(occupied)] for j in range(-7, 8) if j):
            continue
        if not (keys[:, slot] == tag).all() or len(members) >= 255:
            continue
        weights = hist[:, slot].astype(int)
        assert (weights >= 1).all() and (weights <= len(members)).all()
        if len(trainers) != 1:
            continue
        if len(members) == 1:
            assert (weights == 1).all()
            stats["trainer_alone"] += 1
            continue
        stats["one_with_cold"] += 1
        stats["more_than_one"] += int(weights.max() > 1)
        stats["changed"] += int(weights.max() > weights.min())
        stats["crossed_warm"] += int(weights.min() < 4 <= weights.max())
        if weights.min() == 1 and weights.max() == len(members):
            stats["both_extremes"] += 1
            examples.append(dict(slot=slot, cell=[x, y], trainer=trainers[0],
                                 cold=[i for i, train in members if not train], history=weights.tolist()))
    assert stats["cold_only"] and stats["one_with_cold"]
    examples.sort(key=lambda item: -len(item["cold"]))
    print("upper plane", dict(stats), "examples", examples[:2], flush=True)
    return dict(counts=dict(stats), examples=examples)


def sample(client, root, job):
    result = client.call("render_frame", **job)
    return read_queue(root, job, result), *check(root, job, result)


def run(exe, model, root):
    if not __debug__:
        raise RuntimeError("请启用 Python 断言")
    root.mkdir(parents=True, exist_ok=False)
    sky = fixture(root) / "sky8-1k.hdr"
    os.environ.update(THREERT_SEED="24301", THREERT_CACHE="1", THREERT_ADAPTIVE_CACHE="1",
                      THREERT_INDIRECT_REUSE="1", THREERT_SUBGROUPS="0")
    base = dict(width=256, height=144, frames=1, sample_stats=True, tile=128, halo=16,
                cache_pilot=1, cache_audit=True, cache_queue=True, verify_order=True)
    job = dict(base, name="last", tile=97, cache_pilot=4)
    result = cli(exe, sky, model, root, job)
    check(root, job, result)
    assert len(read_queue(root, job, result))
    with Viewer("--headless", model, root, exe=exe, startup=("--panorama", sky), timeout=300) as c:
        reject(c, root, dict(base, name="invalid", cache_audit=False), "--cache-queue")
        demo = [sample(c, root, dict(base, name=f"demo_{i}")) for i in range(3)]
        report("demo", demo)
    planes = panels(root)
    plate = dict(base, eye=[0, 0, .5], target=[0, 0, 0], vertical_fov=60, fast_bounce=False,
                 width=128, height=128, halo=0, uniform_sky=1.0)
    os.environ.update(THREERT_INDIRECT_REUSE="0")
    for adaptive in (1, 0):
        os.environ["THREERT_ADAPTIVE_CACHE"] = str(adaptive)
        label = "adaptive" if adaptive else "fixed"
        with Viewer("--headless", planes, root, exe=exe, timeout=360) as c:
            runs = [sample(c, root, dict(plate, name=f"{label}_{i}")) for i in range(5)]
            report(label, runs)
            evidence = panel_counts(runs[0][0], runs, adaptive)
            # 密集组内的独占格可能全被标签去重排除。独立低密度组必须实际覆盖独占训练者。
            sparse = [sample(c, root, dict(plate, name=f"{label}_sparse_{i}", tile=64)) for i in range(3)]
            report(label+"_sparse", sparse)
            control = panel_counts(sparse[0][0], sparse, adaptive)
            assert control["counts"]["trainer_alone"] > 0
            evidence["sparse"] = control
            (root / (label+".json")).write_text(json.dumps(evidence, indent=2), encoding="utf8")
            if adaptive:
                # 一个 9 MiB 快照中转区最多传 98304 条。实际入队数必须跨过这个边界。
                big = dict(plate, name="paged", tile=512, verify_order=False)
                assert len(sample(c, root, big)[0]) > 98304
            else:
                sample(c, root, dict(plate, name="fixed_last", tile=95, cache_pilot=3))
            empty = dict(plate, name=label+"_empty", eye=[0, 0, 2], target=[0, 0, 3])
            result = c.call("render_frame", **empty)
            assert not len(read_queue(root, empty, result))
            assert result["cache_audit"]["pilot"]["occupied"] == 0
    assert not list(root.glob(".render-*"))


def report(label, runs):
    ordered = [rows[np.argsort(rows[:, 0])] for rows, _, _ in runs]
    print(label, "queue", [(len(x), int((x[:, 1]&1).sum())) for x in ordered], flush=True)
    assert all(np.array_equal(ordered[0], x) for x in ordered[1:])
    for (i, (q, a, x)), (j, (r, b, y)) in combinations(enumerate(runs), 2):
        print(label, i, j, "reordered", int((q[:, 0] != r[:, 0]).sum()),
              "keys", delta(a, b)["changed_keys"], "history", int((a[:, 4] != b[:, 4]).sum()),
              "pixels", int((x != y).any(axis=2).sum()), flush=True)


if __name__ == "__main__":
    run(*(Path(p).resolve() for p in sys.argv[1:]))
