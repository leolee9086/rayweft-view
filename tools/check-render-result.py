"""实窗成片契约。Python 3 + numpy、Pillow、OpenEXR；不使用渲染器自己的解码。"""
import argparse
import json
import os
import subprocess
import shutil
import tempfile
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image


def pixels(path):
    with Image.open(path) as image:
        return np.asarray(image.convert("RGB"), dtype=np.int16)


def metadata(path):
    with Image.open(path) as image:
        return json.loads(image.info["Rayweft"])


def linear(path):
    exr = OpenEXR.File(str(path))
    rgb = exr.channels()["RGB"].pixels
    assert rgb.dtype == np.float32 and np.isfinite(rgb).all(), path
    return json.loads(exr.header()["comments"]), rgb


def identical(a, b):
    left, right = pixels(a), pixels(b)
    assert left.shape == right.shape, (a, b, left.shape, right.shape)
    delta = np.abs(left - right)
    count = int(np.count_nonzero(np.any(delta, axis=2)))
    maximum = int(delta.max())
    print(a.name, b.name, "RGB差异像素", count, "最大通道差", maximum)
    assert count == maximum == 0, (a, b)


def check_camera(log, camera):
    """核实真实窗口没有在测试开始或出图前被导航改变。批量第二机位有意变焦。"""
    eye, target, fov = camera
    back = np.asarray(eye, dtype=np.float32) - np.asarray(target, dtype=np.float32)
    distance = np.linalg.norm(back)
    first_task = None
    for line in log.splitlines():
        if not line.startswith("audit_result="):
            continue
        entry = json.loads(line.split("=", 1)[1])
        stamp = entry["stamp"]
        plan = entry["plan"]
        # 元数据采用 xyzw。局部 +Z 指向后方，q 和 -q 还原出的方向相同。
        x, y, z, w = plan["rotation"]
        axis = [2*(x*z+y*w), 2*(y*z-x*w), 1-2*(x*x+y*y)]
        where = f"验收机位偏离请求：版本 {stamp['version']}，请检查窗口导航及场景重置"
        np.testing.assert_allclose(plan["eye"], eye, rtol=2e-6, atol=2e-6, err_msg=where)
        np.testing.assert_allclose(axis, back / distance, rtol=2e-6, atol=2e-6, err_msg=where)
        np.testing.assert_allclose(plan["orbit_distance"], distance, rtol=2e-6, atol=2e-6, err_msg=where)
        # 即使初始留证因机位改变缺失，也检查首个任务的视角。
        if first_task is None and stamp["task"] != 0:
            first_task = stamp["task"]
        if stamp["task"] == 0 or stamp["task"] == first_task:
            np.testing.assert_allclose(plan["vertical_fov"], fov, rtol=2e-6, err_msg=where)


def verify(root, frames, log, batch=False, enhanced=False, paged=False):
    """对照带版本的窗口实读、发布图、正式文件和四次新帧后的旧版本。"""
    def records(prefix):
        return [json.loads(line[len(prefix):]) for line in log.splitlines() if line.startswith(prefix)]

    entries = records("audit_result=")
    assert len(entries) == (7 if batch else 4), len(entries)
    initial = entries[0]
    assert initial["stamp"]["accumulated"] == 128 and initial["stamp"]["task"] == 0
    assert initial["linear_hdr"] != enhanced
    base = initial["plan"]
    assert (base["profile"]["display_provider"] is not None) == enhanced
    assert metadata(root / "published-0.png") == initial
    identical(root / "scene-0.png", root / "published-0.png")
    prev = initial
    for i, entry in enumerate(entries[1:]):
        index, pos = divmod(i, 3)
        stamp = entry["stamp"]
        step = (1, frames // 2, frames)[pos]
        suffix = str(step) if index == 0 else f"t{stamp['task']}-{step}"
        view = root / f"scene-{suffix}.png"
        result = root / f"published-{suffix}.png"
        assert metadata(result) == entry
        assert stamp["version"] > prev["stamp"]["version"]
        assert stamp["step"] == step and stamp["complete"] == (pos == 2)
        assert (stamp["task"] == prev["stamp"]["task"]) == (pos != 0)
        assert entry["linear_hdr"] != enhanced and not entry["preview_only"]
        assert entry["plan"]["profile"] == base["profile"] and entry["plan"]["scene"] == base["scene"]
        if paged:
            assert entry["plan"]["size"] == [2560, 1697]
            assert entry["preview_size"] == [2048, 1358]
            segment = entry["paging"]
            first = (0, 1, 2)[pos]
            assert segment["first_frame"] == first and segment["frames"] == step - first
            assert stamp["accumulated"] == step and entry["effective_history"] == step
            assert entry["history_change"] == ("extent" if not pos else None)
            assert_fit(view, result, entry["preview_size"])
        elif not batch:
            identical(view, result)
            assert stamp["accumulated"] == 128 + step and entry["history_change"] is None
            assert entry["plan"] == base
            assert entry["effective_history"] == initial["effective_history"] + step
        else:
            assert entry["plan"]["size"] == [513, 289]
            assert stamp["accumulated"] == step
            if pos == 0:
                assert entry["history_change"] == ("camera" if index else "extent")
            # 比例不等时只检验无拉伸的内容区与黑边；采样在 WGSL 中按像素中心取最近邻。
            assert_fit(view, result)
        if pos == 2:
            photo = root / (f"view-{index+1:03}.png" if batch else "photo.png")
            identical(photo, result)
            assert metadata(photo) == entry
            if not enhanced:
                head, data = linear(root / f"published-{suffix}.exr")
                assert head == entry and list(data.shape[:2][::-1]) == entry["plan"]["size"]
        prev = entry
    assert records("audit_retained=") == [prev]
    moved, = records("audit_moved=")
    assert moved["stamp"]["task"] == 0 and moved["stamp"]["accumulated"] == 4
    assert moved["plan"]["rotation"] != prev["plan"]["rotation"]
    assert moved["plan"]["size"] == base["size"]
    assert moved["plan"]["profile"] == base["profile"]
    identical(root / "retained.png", view)
    identical(root / "final-after.png", result)
    identical(root / "first-after.png", root / "published-1.png")
    assert metadata(root / "final-after.png") == prev
    assert metadata(root / "first-after.png") == entries[1]
    if enhanced:
        assert not list(root.glob("*.exr"))
    else:
        head2, data2 = linear(root / "final-after.exr")
        assert head2 == head and np.array_equal(data2, data)
    print("通过", root.name, "任务、版本、额外帧、累计帧", prev["stamp"])


def assert_fit(scene, published, preview=None):
    dest, src = pixels(scene), pixels(published)
    h, w = dest.shape[:2]
    if preview is not None:
        # 先从同版完整 PNG 按全幅中心算缩略图，再按窗口实际适配规则取样。
        def centers(n, full):
            return (2 * np.arange(n, dtype=np.int64) + 1) * full // (2 * n)
        pw, ph = preview
        src = src[np.ix_(centers(ph, src.shape[0]), centers(pw, src.shape[1]))]
    sh, sw = src.shape[:2]
    ratio = np.float32(min(w / sw, h / sh))
    def axis(n, m):
        return (np.arange(n, dtype=np.float32) + .5 - .5*n) / ratio + .5*m
    x, y = axis(w, sw), axis(h, sh)
    valid_x, valid_y = (x >= 0) & (x < sw), (y >= 0) & (y < sh)
    expected = np.zeros_like(dest)
    expected[np.ix_(valid_y, valid_x)] = src[np.ix_(y[valid_y].astype(int), x[valid_x].astype(int))]
    # 跨设备浮点除法可能在极靠近整数时改变最终选中的一列或一行。
    interior = np.ix_(np.abs(y - np.rint(y)) > 1e-4, np.abs(x - np.rint(x)) > 1e-4)
    assert np.array_equal(dest[interior], expected[interior]), scene
    assert not dest[~valid_y].any() and not dest[:, ~valid_x].any()


def replay(exe, source, reference, dest):
    """换进程、无场景和旁车。即使环境改变，显影仍只能按 EXR 内记录的条件。"""
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAYWEFT_TEST_")}
    env.update(THREERT_NO_GRAIN="1", THREERT_SEED="101")
    with tempfile.TemporaryDirectory(dir=dest.parent) as work:
        isolated = Path(work).resolve() / "only.exr"
        shutil.copyfile(source, isolated)
        subprocess.run([exe.resolve(), "--replay-display", isolated, dest.resolve()],
                       env=env, cwd=work, check=True)
    assert metadata(dest) == metadata(reference)
    identical(reference, dest)


def run(args):
    if args.frames < 4 or args.frames > 16777216:
        raise ValueError("验收须有互不相同的早、中、末阶段")
    if args.paged and (args.frames != 4 or args.enhanced or args.batch):
        raise ValueError("分页场景验收请指定 --paged --frames 4，不启用增强或批量")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAYWEFT_TEST_")}
    env.update(THREERT_SEED=str(args.seed), RAYWEFT_TEST_AUDIT=str(out),
               RAYWEFT_TEST_PHOTO=str(out if args.batch else out / "photo.png"),
               RAYWEFT_TEST_FRAMES=str(args.frames), RAYWEFT_OPEN_NR=str(int(args.enhanced)))
    if args.paged:
        env["RAYWEFT_TEST_SIZE"] = "2560x1697"
    if args.batch:
        env["RAYWEFT_TEST_BATCH"] = "1"
    if args.enhanced:
        env["RAYWEFT_TEST_ENHANCED"] = "1"
    if args.switch_document:
        env["RAYWEFT_TEST_SWITCH_DOCUMENT"] = str(args.switch_document.resolve())
    camera = json.loads(args.camera) if args.camera else None
    if camera is not None:
        env["RAYWEFT_TEST_CAMERA"] = json.dumps(camera)
    command = [args.exe.resolve(), "--smoke-rt", args.scene.resolve()]
    with (out / "run.log").open("xb") as stream:
        status = subprocess.run(command, env=env, stdout=stream, stderr=subprocess.STDOUT)
    log = (out / "run.log").read_text(encoding="utf-8")
    if camera is not None:
        check_camera(log, camera)
    if status.returncode:
        raise RuntimeError(f"实窗失败，见 {out / 'run.log'}")
    verify(out, args.frames, log, args.batch, args.enhanced, args.paged)
    events = log.splitlines()
    receipts = [line for line in events if line.startswith("audit_encoded=")]
    assert len(receipts) == (2 if args.batch else 1), receipts
    assert all(line.endswith("same_document=" + str(not args.switch_document).lower()) for line in receipts)
    assert log.index("audit_moved=") < log.index("audit_release=") < log.index("photo=")
    print("延迟写盘回执", receipts)
    if not args.enhanced:
        for source in sorted(out.glob("published-*.exr")):
            replay(args.exe, source, source.with_suffix(".png"), out / ("replay-" + source.stem + ".png"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", type=Path)
    parser.add_argument("out", type=Path, help="新证据目录，不覆盖旧结果")
    parser.add_argument("--exe", type=Path, default=Path("target/release/rayweft-view.exe"))
    parser.add_argument("--frames", type=int, default=256)
    parser.add_argument("--seed", type=int, default=24301)
    parser.add_argument("--camera", help="JSON: [眼点 xyz, 目标 xyz, 垂直视角（度）]")
    parser.add_argument("--batch", action="store_true")
    parser.add_argument("--paged", action="store_true", help="2560×1697 全画幅，强制检验缩略预览与历史")
    parser.add_argument("--enhanced", action="store_true")
    parser.add_argument("--switch-document", type=Path, help="旧图开始写盘前先打开另一文档")
    run(parser.parse_args())
