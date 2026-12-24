"""无窗口：逐带复核真实成片两遍的落盘像素，分别用单个 EXR 隔离重显。"""
import argparse
from contextlib import ExitStack, contextmanager
import json
import math
import os
from pathlib import Path
import runpy
import shutil
import tempfile

import numpy as np
from PIL import Image

from check_sky_catalog import fixture
from viewer_client import Viewer

paged = runpy.run_path(str(Path(__file__).with_name("check-paged-result.py")))


class Errors:
    def __init__(self):
        self.pixels = self.changed = self.channels = 0
        self.maximum = self.square = 0.0

    def add(self, delta):
        if not delta.size:
            return
        rgb = delta.reshape(-1, 3)
        self.pixels += len(rgb)
        changed = rgb != 0
        self.channels += int(np.count_nonzero(changed))
        if changed.any():
            self.changed += int(np.count_nonzero(changed.any(axis=1)))
            self.maximum = max(self.maximum, float(np.abs(rgb).max()))
            self.square += float(np.sum(rgb * rgb, dtype=np.float64))

    def check(self, observed):
        if not self.pixels:
            assert observed is None, observed
            return
        assert observed["pixels"] == self.pixels
        assert observed["changed_pixels"] == self.changed
        assert observed["changed_channels"] == self.channels
        assert observed["equal"] is (self.changed == 0)
        assert observed["max_abs"] == self.maximum
        assert math.isclose(observed["rmse"], math.sqrt(self.square / (3*self.pixels)), rel_tol=1e-9)


def masks(size, job, record, pair):
    report = record["comparison"]
    passes = report["segments"]
    assert len(passes) == 2
    axis = [np.zeros(n, dtype=bool) for n in size]
    for i, (segments, meta) in enumerate(zip(passes, pair, strict=True)):
        edge = job.get("compare_tile", job.get("tile")) if i else job.get("tile")
        reverse = job.get("reverse_tiles", False) ^ bool(i and job.get("verify_order"))
        assert segments[-1] == meta["paging"]
        done = 0
        for seg in segments:
            assert seg["first_frame"] == done and seg["frames"] > 0
            done += seg["frames"]
            assert seg["pilot_frames"] == record["pilot_frames"]
            assert seg["pilot_size"] == pair[0]["paging"]["pilot_size"]
            assert seg["reverse"] is reverse and seg["edge"] == edge
            for marks, cuts in zip(axis, paged["cut_positions"](size, seg), strict=True):
                for cut in cuts:
                    marks[max(0, cut-4):cut+4] = True
        assert done == job["frames"]
    if job.get("verify_order"):
        assert passes[1] == [dict(seg, reverse=not seg["reverse"]) for seg in passes[0]]
    return axis


def compare(size, axis, report, read):
    w, h = size
    xs, ys = axis
    assert report["seam_radius"] == 4
    regions = {key: Errors() for key in ("full", "seams", "interior")}
    # 先转双精度，避免 u8 回绕或 f32 在算差时溢出。只对当前条带分配浮点数组。
    for y in range(0, h, 64):
        end = min(h, y+64)
        seam = xs[None, :] | ys[y:end, None]
        a, b = read(y, end)
        assert a.shape == b.shape == (end-y, w, 3)
        delta = np.subtract(a, b, dtype=np.float64)
        assert np.isfinite(delta).all()
        regions["full"].add(delta)
        regions["seams"].add(delta[seam])
        regions["interior"].add(delta[~seam])
    for name, errors in regions.items():
        errors.check(report[name])


def linear_strip(image, width, y, end):
    exr, f32 = image
    planes = exr.channels(["R", "G", "B"], f32, y, end-1)
    return np.stack([np.frombuffer(x, np.float32) for x in planes], axis=1).reshape(end-y, width, 3)


@contextmanager
def png(path, size, meta):
    # 限额只针对本次生成的画幅，退出时恢复。Pillow 解码 PNG 需驻留整幅。
    previous = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = max(previous or 0, math.prod(size))
    try:
        with Image.open(path) as image:
            assert image.size == tuple(size) and image.mode == "RGB"
            assert json.loads(image.info["Rayweft"]) == meta
            image.load()
            yield image
    finally:
        Image.MAX_IMAGE_PIXELS = previous


def replay(exe, root, size, meta, source, original):
    dest = root / (source.stem + "-replay.png")
    env = dict(os.environ, THREERT_NO_GRAIN="1", THREERT_SEED="101")
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        only = Path(tmp) / "only.exr"
        shutil.copyfile(source, only)
        stats = paged["measured"]([exe, "--replay-display", only, dest], dest.with_suffix(".log"),
                                  Path(tmp), env)
    with png(original, size, meta) as a, png(dest, size, meta) as b:
        w, h = size
        for y in range(0, h, 128):
            box = (0, y, w, min(y+128, h))
            assert a.crop(box).tobytes() == b.crop(box).tobytes(), (source.name, y)
    return dict(stats, different_pixels=0)


def verify(exe, root, job, record, render=None):
    folder = root / job["name"]
    assert json.loads((folder / "result.json").read_bytes()) == record
    assert record["product"] == "render-result" and record["stop_reason"] == "frame_cap"
    size = [job["width"], job["height"]]
    assert size == record["size"]
    report = record["comparison"]
    assert record["frames"] == report["frames_per_pass"] == job["frames"]
    repeat = report["repeat"]
    pair = [record["result"], repeat["result"]]
    order = job.get("verify_order", False)
    kind, stem = ("order", "opposite") if order else ("tile_size", "alternate")
    assert report["kind"] == kind and repeat["linear"] == stem+".exr" and repeat["display"] == stem+".png"
    assert pair[0]["plan"] == pair[1]["plan"] and pair[0]["plan"]["size"] == size
    assert pair[0]["stamp"]["task"] != pair[1]["stamp"]["task"]
    for version, meta in enumerate(pair, 1):
        stamp = meta["stamp"]
        assert stamp["version"] == version and stamp["complete"] and meta["linear_hdr"]
        assert stamp["step"] == stamp["accumulated"] == meta["effective_history"] == job["frames"]
        assert meta["frame_index"] == job["frames"] - 1
    cache = os.environ["THREERT_CACHE"] == "1"
    assert pair[0]["plan"]["profile"]["cache"] is report["shared_pilot"] is cache
    assert record["pilot_frames"] == (32 if cache else 0)
    assert record["transport"]["radiance_cache"] == ("frozen" if cache else "off")
    stages = record["stage_ms"]
    assert math.isclose(stages.get("pilot", 0), record["pilot_ms"], abs_tol=0.001)
    assert math.isclose(sum(stages.values()), record["through_write_ms"], abs_tol=0.001)
    for key, data in (("render", record), ("repeat_render", repeat)):
        assert stages[key] == data["render_wait_ms"] > 0
        assert math.isclose(sum(data["render_detail_ms"].values()), stages[key], abs_tol=0.001)
    assert min(stages[k] for k in ("comparison", "exr_write", "png_write", "repeat_exr_write", "repeat_png_write")) > 0
    axis = masks(size, job, record, pair)
    linear = [folder / "linear.exr", folder / repeat["linear"]]
    display = [folder / "display.png", folder / repeat["display"]]
    assert set(folder.iterdir()) == {*linear, *display, folder / "result.json"}
    with ExitStack() as stack:
        hdr = [stack.enter_context(paged["open_linear"](p, size, m)) for p, m in zip(linear, pair, strict=True)]
        compare(size, axis, report["linear"], lambda y, end: [linear_strip(img, size[0], y, end) for img in hdr])
    with ExitStack() as stack:
        rgb = [stack.enter_context(png(p, size, m)) for p, m in zip(display, pair, strict=True)]
        compare(size, axis, report["display"], lambda y, end: [np.asarray(img.crop((0, y, size[0], end))) for img in rgb])
        for img in rgb:
            assert any(hi > lo for lo, hi in img.getextrema()), "整幅为常色"
    print(folder.name, "HDR", report["linear"]["full"], "RGB", report["display"]["full"], flush=True)
    audit = dict(job=job, render=render, stages=stages, linear=report["linear"], display=report["display"])
    if render is not None:
        audit["replay"] = [replay(exe, root, size, m, src, dst)
                           for m, src, dst in zip(pair, linear, display, strict=True)]
    with (root / (folder.name+"-audit.json")).open("x", encoding="utf-8") as out:
        json.dump(audit, out, indent=2, allow_nan=False)
    print(folder.name, "verified", stages, flush=True)


def cli(exe, model, root, job, cache=True):
    root.mkdir(parents=True, exist_ok=False)
    sky = fixture(root) / "sky8-1k.hdr"
    os.environ["THREERT_CACHE"] = "1" if cache else "0"
    cmd = [exe, "--panorama", sky, "--render", model, root, job["name"]]
    for key, value in job.items():
        if key != "name" and value is not False:
            cmd.append("--" + key.replace("_", "-"))
            if value is not True:
                cmd.append(str(value))
    log = root / "render.log"
    stats = paged["measured"](cmd, log, root, os.environ.copy())
    with log.open("rb") as lines:
        records = [json.loads(line) for line in lines if line.startswith(b'{"') and b'"comparison"' in line]
    assert len(records) == 1
    assert not list(root.glob(".render-*"))
    verify(exe, root, job, records[0], stats)


def mcp(exe, model, root):
    root.mkdir(parents=True, exist_ok=False)
    sky = fixture(root) / "sky8-1k.hdr"
    os.environ["THREERT_CACHE"] = "1"
    base = dict(width=513, height=355, tile=64, frames=5, reverse_tiles=True)
    with Viewer("--headless", model, root, exe=exe, startup=("--panorama", sky), timeout=300) as client:
        for job in (dict(base, name="order", verify_order=True),
                    dict(base, name="size", compare_tile=219),
                    dict(base, name="merged", width=127, height=97, verify_order=True),
                    dict(name="auto", width=4097, height=137, frames=2, compare_tile=512)):
            verify(exe, root, job, client.call("render_frame", **job))
        for i, options in enumerate((
            dict(tile=None), dict(compare_tile=256), dict(cache_pilot=1), dict(halo=1),
            dict(cache_audit=True), dict(display_only=True), dict(budget_ms=20),
            dict(verify_order=False, compare_tile=64), dict(verify_order=False, compare_tile=2049),
        )):
            job = dict(base, name=f"bad_{i}", verify_order=True)
            job.update(options)
            try:
                client.call("render_frame", **job)
            except ValueError:
                assert not (root / job["name"]).exists()
            else:
                raise AssertionError(options)
        single = client.call("render_frame", name="single", **base)
        assert "comparison" not in single and "repeat_render" not in single["stage_ms"]
        assert {p.name for p in (root / "single").iterdir()} == {"result.json", "linear.exr", "display.png"}
    assert not list(root.glob(".render-*"))
    print("MCP: 4 paired, 9 rejected, 1 single", flush=True)


def main():
    if not __debug__:
        raise RuntimeError("请启用 Python 断言")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("model", type=Path)
    parser.add_argument("root", type=Path, help="不存在的新目录")
    parser.add_argument("--large", action="store_true", help="只测 20K 自动布局倒序，单帧")
    args = parser.parse_args()
    exe, model = args.exe.resolve(strict=True), args.model.resolve(strict=True)
    root = args.root.resolve()
    os.environ.update(RAYWEFT_OPEN_NR="0", THREERT_SEED="24301", THREERT_FILM_STATS="1")
    if args.large:
        cli(exe, model, root, dict(name="large", width=20480, height=11520, frames=1, verify_order=True))
        return
    root.mkdir(parents=True, exist_ok=False)
    cli(exe, model, root / "tiles", dict(name="tiles", width=961, height=607, frames=5, tile=256, compare_tile=961))
    cli(exe, model, root / "off", dict(name="off", width=509, height=311, frames=3, tile=128, verify_order=True), cache=False)
    mcp(exe, model, root / "mcp")


if __name__ == "__main__":
    main()
