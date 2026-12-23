"""无窗口先导缓存复核。仅对固定小样例完整解码；不假定不同任务一定相等或一定不同。

需要支持分离式布局的光追设备、NumPy、OpenEXR 3 和 Pillow。第三个参数必须是新目录。
"""

import json
import math
import os
import struct
import sys
from itertools import combinations
from pathlib import Path

import numpy as np
import OpenEXR

from check_sky_catalog import fixture
from check_tile_comparison import cli
from viewer_client import Viewer


def read_snapshot(path, info):
    """独立解码小端稀疏文件；键只作整数，不能当作 float 检查有限性。"""
    raw = path.read_bytes()
    magic, size, words = struct.unpack_from("<8sII", raw)
    assert (magic, size, words) == (b"RWCAUD01", 1 << 18, 10)
    assert len(raw) == 16 + info["records"] * 40
    rows = np.frombuffer(raw, dtype="<u4", offset=16).reshape(-1, words)
    idx = rows[:, 0]
    assert (idx < size).all() and (idx[1:] > idx[:-1]).all()
    assert rows[:, 1:].any(axis=1).all()
    slots = np.zeros((size, 9), dtype="<u4")
    slots[idx] = rows[:, 1:]
    occupied = slots[:, 0] != 0
    assert occupied.sum() == info["occupied"]
    assert np.isfinite(slots[:, 1:].view("<f4")).all()
    hist = np.floor(slots[occupied, 4].view("<f4"))
    weights, counts = np.unique(hist, return_counts=True)
    assert info["history"] == {str(int(w)): int(n) for w, n in zip(weights, counts, strict=True)}
    return slots


def delta(a, b):
    change = a != b
    keys = change[:, 0]
    values = change[:, 1:].any(axis=1)
    occupied = a[:, 0] != 0
    return dict(equal=not change.any(), changed_slots=int(change.any(axis=1).sum()),
                changed_occupancy=int((occupied != (b[:, 0] != 0)).sum()),
                changed_keys=int(keys.sum()), changed_values=int(values.sum()),
                same_key_changed_values=int((occupied & ~keys & values).sum()))


def by_tag(a, b):
    """只匹配各自出现一次的非零短标签；重复的不配对，也不能排除两次间的标签碰撞。"""
    def index(slots):
        tags, first, count = np.unique(slots[:, 0], return_index=True, return_counts=True)
        used = tags != 0
        return tags[used], first[used], count[used]

    ka, ia, ca = index(a)
    kb, ib, cb = index(b)
    common, x, y = np.intersect1d(ka, kb, assume_unique=True, return_indices=True)
    ok = (ca[x] == 1) & (cb[y] == 1)
    u, v = ia[x[ok]], ib[y[ok]]
    diff = a[u] != b[v]
    rgb = diff[:, [1, 2, 3, 5, 6, 7]].any(axis=1)
    return dict(only_a=len(ka) - len(common), only_b=len(kb) - len(common),
                repeated_a=int((ca > 1).sum()), repeated_b=int((cb > 1).sum()),
                matched=len(u), moved=int((u != v).sum()), changed=int(diff.any(axis=1).sum()),
                rgb=int(rgb.sum()), history=int(diff[:, 4].sum()), meta=int(diff[:, 8].sum()),
                rgb_same_history=int((rgb & ~diff[:, 4]).sum()))


def check(root, job, result):
    folder = root / job["name"]
    assert result == json.loads((folder / "result.json").read_text(encoding="utf8"))
    assert result["seed"] == 24301 and result["transport"]["radiance_cache"] == "frozen"
    assert result["pilot_size"] == [job["tile"]] * 2 and result["cache_pilot"] == job["cache_pilot"]
    stages = result["stage_ms"]
    assert math.isclose(sum(stages.values()), result["through_write_ms"])
    assert result["pilot_ms"] == stages["cache_pilot"]
    assert result["render_wait_ms"] == result["passes"][0]["render_wait_ms"]
    assert math.isclose(stages["render"], sum(p["render_wait_ms"] for p in result["passes"]))
    for info, ms in zip(result["passes"], result["pass_ms"], strict=True):
        assert "cache_audit" not in info["stage_ms"]
        assert math.isclose(sum(info["stage_ms"].values()), ms)
    images = ["linear.exr"]
    if job.get("verify_order"):
        images.append("opposite.exr")
    elif "compare_tile" in job:
        images.append("alternate.exr")
    assert [p["file"] for p in result["passes"]] == images
    expected = {"result.json", *images}
    if not job.get("cache_audit"):
        assert "cache_audit" not in result and "cache_audit" not in stages
        assert {p.name for p in folder.iterdir()} == expected
        return
    audit = result["cache_audit"]
    assert stages["cache_audit"] > 0 and audit["format"] == "RWCAUD01"
    assert audit["slots"] == 1 << 18 and audit["pilot"]["occupied"] > 0
    assert audit["pilot"]["file"] == "cache-pilot.bin"
    expected.add("cache-pilot.bin")
    if job.get("cache_queue"):
        assert audit["queue"]["file"] == "cache-queue.bin"
        expected.add("cache-queue.bin")
    else:
        assert "queue" not in audit
    pilot = read_snapshot(folder / "cache-pilot.bin", audit["pilot"])
    rgb = []
    for n, (name, after) in enumerate(zip(images, audit["passes"], strict=True), 1):
        file = f"cache-pass-{n}.bin"
        expected.add(file)
        assert after["image"] == name and after["snapshot"]["file"] == file
        now = read_snapshot(folder / file, after["snapshot"])
        assert delta(pilot, now) == after["vs_pilot"] and after["vs_pilot"]["equal"]
        image = OpenEXR.File(str(folder / name)).channels()["RGB"].pixels.astype(np.float64)
        assert image.shape == (job["height"], job["width"], 3) and np.isfinite(image).all()
        rgb.append(image)
    assert {p.name for p in folder.iterdir()} == expected
    if len(rgb) == 2:
        equal = np.array_equal(*rgb)
        assert result["comparison"]["full"]["equal"] == equal
        if job.get("verify_order"):
            assert equal, job["name"]
    print(job["name"], "occupied", audit["pilot"]["occupied"], "max_history",
          max(map(int, audit["pilot"]["history"])), "unchanged_passes", len(rgb),
          "audit_ms", round(stages["cache_audit"], 3), flush=True)
    return pilot, rgb[0]


def reject(client, root, job, message):
    try:
        client.call("render_frame", **job)
    except ValueError as exc:
        assert message in str(exc), exc
        assert not (root / job["name"]).exists()
    else:
        raise AssertionError(job)


def report(pairs):
    for (left, (a, x)), (right, (b, y)) in combinations(pairs.items(), 2):
        d = x - y
        print(json.dumps(dict(pair=[left, right], slots=delta(a, b), tags=by_tag(a, b),
                              pixels=int((d != 0).any(axis=2).sum()),
                              rmse=float(np.sqrt(np.mean(d * d))))), flush=True)


def run(exe, model, root):
    if not __debug__:
        raise RuntimeError("请启用 Python 断言")
    root.mkdir(parents=True, exist_ok=False)
    sky = fixture(root) / "sky8-1k.hdr"
    os.environ.update(THREERT_SEED="24301", THREERT_CACHE="1", THREERT_ADAPTIVE_CACHE="1",
                      THREERT_INDIRECT_REUSE="1")
    base = dict(width=256, height=144, frames=1, sample_stats=True, tile=128, halo=16,
                cache_pilot=1, cache_audit=True)
    job = dict(base, name="size", compare_tile=256, frames=4, cache_pilot=32)
    check(root, job, cli(exe, sky, model, root, job))
    with Viewer("--headless", model, root, exe=exe, startup=("--panorama", sky), timeout=240) as c:
        job = dict(base, name="single", height=157, width=261, tile=97, reverse_tiles=True)
        check(root, job, c.call("render_frame", **job))
        pairs = {}
        for i in range(3):
            job = dict(base, name=f"pilot_{i}", verify_order=True)
            result = c.call("render_frame", **job)
            assert result["resident"]
            pairs[job["name"]] = check(root, job, result)
        report(pairs)
        job = dict(base, name="default")
        del job["cache_audit"]
        check(root, job, c.call("render_frame", **job))
        for i, bad in enumerate((dict(cache_pilot=0), dict(sample_stats=False), dict(tile=None))):
            reject(c, root, dict(base, name=f"invalid_{i}", **bad), "--cache-audit")
    os.environ["THREERT_CACHE"] = "0"
    with Viewer("--headless", model, root, exe=exe, startup=("--panorama", sky), timeout=240) as c:
        reject(c, root, dict(base, name="disabled"), "缓存检查需要启用辐亮度缓存")
    assert not list(root.glob(".render-*"))
    print("CLI 1 + MCP 5; rejected 4; no partial output")


if __name__ == "__main__":
    run(*(Path(p).resolve() for p in sys.argv[1:]))
