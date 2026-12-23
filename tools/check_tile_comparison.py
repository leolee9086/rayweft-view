"""无窗口分块对照验收：用 OpenEXR 解码小画幅，独立核算 CLI、MCP 和磁盘记录。

需要支持分离式缓存布局的光追设备、NumPy、OpenEXR 3 及 Pillow。输出必须是新目录。
"""

import json
import math
import os
import runpy
import subprocess
import sys
from pathlib import Path

import numpy as np
import OpenEXR

from check_sky_catalog import fixture
from viewer_client import Viewer

# 独立解析偏移表确认实际写入顺序；像素解码完全交给 OpenEXR。
header = runpy.run_path(str(Path(__file__).with_name("check-tiles.py")))["header"]


def check_metrics(observed, delta):
    if not delta.size:
        assert observed is None, observed
        return
    rgb = delta.reshape(-1, 3)
    changed = rgb != 0
    assert observed["pixels"] == len(rgb)
    assert observed["changed_pixels"] == np.count_nonzero(changed.any(axis=1))
    assert observed["changed_channels"] == np.count_nonzero(changed)
    assert observed["equal"] is (not changed.any())
    assert observed["max_abs"] == np.max(np.abs(rgb))
    assert math.isclose(observed["rmse"], np.sqrt(np.mean(rgb * rgb)), rel_tol=1e-11)


def check(root, job, result):
    directory = root / job["name"]
    saved = json.loads((directory / "result.json").read_text(encoding="utf8"))
    assert result == saved, job["name"]
    w, h = job["width"], job["height"]
    edge, frames, pilot = job["tile"], job["frames"], job["cache_pilot"]
    reverse = job.get("reverse_tiles", False)
    order = job.get("verify_order", False)
    plan = [(edge, reverse, "linear.exr")]
    if order:
        plan.append((edge, not reverse, "opposite.exr"))
    elif "compare_tile" in job:
        plan.append((job["compare_tile"], reverse, "alternate.exr"))
    assert {p.name for p in directory.iterdir()} == {"result.json", *(p[2] for p in plan)}
    assert result["size"] == [w, h] and result["seed"] == 24301
    assert result["product"] == "raw-path-statistics"
    assert result["linear"] == "native-path-mean-tiled"
    assert result["frames"] == frames and result["cache_pilot"] == pilot
    if pilot:
        assert result["pilot_size"] == [edge, edge]
        assert result["transport"]["radiance_cache"] == "frozen"
    else:
        assert "pilot_size" not in result
    stages = result["stage_ms"]
    assert math.isclose(sum(stages.values()), result["through_write_ms"])
    assert result["render_wait_ms"] == result["passes"][0]["render_wait_ms"]
    assert math.isclose(stages["render"], sum(p["render_wait_ms"] for p in result["passes"]))
    images = []
    mask = np.zeros((h, w), dtype=bool)
    for (tile, rev, name), info, ms in zip(plan, result["passes"], result["pass_ms"], strict=True):
        assert info["file"] == name and info["reverse"] is rev
        assert info["edge"] == tile and info["frames"] == frames
        assert info["work_size"] == [tile + 2 * job["halo"]] * 2
        assert "comparison" not in info["stage_ms"]
        assert info["render_wait_ms"] == info["stage_ms"]["render"]
        assert math.isclose(ms, sum(info["stage_ms"].values()))
        path = directory / name
        with path.open("rb") as stream:
            width, height, tx, ty, nx, offsets = header(stream)
        assert (width, height, tx, ty) == (w, h, tile, tile)
        assert list(offsets) == sorted(set(offsets), reverse=rev)
        assert info["tiles"] == len(offsets) and info["grid"] == [nx, len(offsets) // nx]
        rgb = OpenEXR.File(str(path)).channels()["RGB"].pixels.astype(np.float64)
        assert rgb.shape == (h, w, 3) and np.isfinite(rgb).all()
        images.append(rgb)
        for x in range(tx, w, tx):
            mask[:, x - 4:x + 4] = True
        for y in range(ty, h, ty):
            mask[y - 4:y + 4, :] = True
    if len(plan) == 1:
        assert "comparison" not in result and "comparison" not in stages
        print(job["name"], "single pass")
        return
    assert stages["comparison"] > 0
    report = result["comparison"]
    assert report["kind"] == ("order" if order else "tile_size")
    assert report["shared_pilot"] is True and report["pilot_size"] == [edge, edge]
    assert report["pilot_frames"] == pilot and report["frames_per_pass"] == frames
    assert report["seam_radius"] == 4
    delta = images[0] - images[1]
    check_metrics(report["full"], delta)
    check_metrics(report["seams"], delta[mask])
    check_metrics(report["interior"], delta[~mask])
    print(job["name"], report["full"], "seams:", report["seams"],
          "comparison_ms:", stages["comparison"], flush=True)


def cli(exe, sky, model, root, job):
    args = [exe, "--panorama", sky, "--render", model, root, job["name"]]
    for key, value in job.items():
        if key == "name" or value is False:
            continue
        args.append("--" + key.replace("_", "-"))
        if value is not True:
            args.append(str(value))
    completed = subprocess.run(args, check=True, timeout=180, stdout=subprocess.PIPE)
    # 设备及场景诊断逐行输出在前，CLI 最后一行才是任务回执。
    return json.loads(completed.stdout.splitlines()[-1])


def run(exe, model, root):
    if not __debug__:
        raise RuntimeError("请启用 Python 断言")
    root.mkdir(parents=True, exist_ok=False)
    os.environ.pop("THREERT_CACHE", None)
    os.environ["THREERT_SEED"] = "24301"
    sky = fixture(root) / "sky8-1k.hdr"
    base = dict(width=256, height=144, frames=4, sample_stats=True, tile=128, cache_pilot=32, halo=16)
    for job in (
        dict(base, name="order", verify_order=True),
        dict(base, name="size", compare_tile=256),
        dict(base, name="no_halo", halo=0, compare_tile=256),
    ):
        check(root, job, cli(exe, sky, model, root, job))
    with Viewer("--headless", model, root, exe=exe, startup=("--panorama", sky), timeout=240) as client:
        for job in (
            dict(base, name="offset", width=259, height=161, tile=80, compare_tile=129, reverse_tiles=True),
            dict(base, name="reverse", width=257, height=143, verify_order=True, reverse_tiles=True),
            dict(base, name="one", width=113, height=71, verify_order=True),
            dict(base, name="single", cache_pilot=0),
        ):
            check(root, job, client.call("render_frame", **job))
        for i, invalid in enumerate((
            dict(verify_order=True, cache_pilot=0),
            dict(compare_tile=128),
            dict(verify_order=True, compare_tile=256),
            dict(sample_stats=False, compare_tile=256),
            dict(verify_order=True, budget_ms=100),
        )):
            name = f"invalid_{i}"
            try:
                client.call("render_frame", **dict(base, name=name, **invalid))
            except ValueError:
                assert not (root / name).exists()
            else:
                raise AssertionError(invalid)
    assert not list(root.glob(".render-*"))
    print("CLI 3 + MCP 4; rejected 5; no partial output")


if __name__ == "__main__":
    run(*(Path(p).resolve() for p in sys.argv[1:]))
