"""Windows，RTX：同预算实窗旧文件/新文件、显式原始统计与独立种子参考。

先在新目录运行 capture，再运行 report。旧版参数是只加实窗观察器的 α103，
不是使用 --render 模拟旧摄影。显存和进程时长包括实窗观察器及退出。
report 可用 --reference 统一替换所有组的比较基准；--additional-reference 加入独立种子，
--without-reuse 逐种子验证间接复用，--report-dir 保留原采集和旧报告。
"""
import argparse
import importlib
import json
import os
from pathlib import Path

import numpy as np
import OpenEXR
from PIL import Image
from scipy import ndimage as nd

from check_diffuse_fireflies import fixture

# 共用进程峰值测量和窗口契约，不另写一套近似的屏幕取图或显影。
measured = importlib.import_module("check-paged-result").measured
contract = importlib.import_module("check-render-result")
SEEDS = (24301, 32791, 44201)
REF_SEED = 854217
BISTRO = [[-5.677999973297119, 2.053999900817871, 3.5280001163482666],
          [-5.8171000480651855, 2.0339999198913574, 4.518080234527588], 59.58760070800781]
BENCH = [[0, 0, 2.5], [0, 0, 0], 40]
SIZE = (1100, 720)


def write(path, data):
    with path.open("x", encoding="utf-8") as out:
        json.dump(data, out, ensure_ascii=False, indent=2, allow_nan=False)


def read(path):
    return json.loads(path.read_bytes())


def run(cmd, root, seed, **extra):
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAYWEFT_TEST_")}
    env.update(THREERT_SEED=str(seed), RAYWEFT_OPEN_NR="0", **extra)
    info = measured(cmd, root / "run.log", Path.cwd(), env)
    info["seed"] = seed
    write(root / "process.json", info)
    print(root.name, seed, round(info["seconds"], 2), info["sampled_dedicated"], flush=True)
    return (root / "run.log").read_text(encoding="utf-8", errors="replace")


def visual(exe, scene, root, camera, seed, frames, ext, old):
    root.mkdir()
    output = root / ("photo." + ext)
    log = run([exe, "--smoke-rt", scene], root, seed, RAYWEFT_TEST_AUDIT=str(root),
              RAYWEFT_TEST_PHOTO=str(output), RAYWEFT_TEST_FRAMES=str(frames),
              RAYWEFT_TEST_LINEAR_STAGES="1", RAYWEFT_TEST_CAMERA=json.dumps(camera))
    if old:
        assert "audit_step=0 size=1100x720 samples=128" in log
        assert "history=1 bounces=8 fast=false interfaces=true transmission=8 path_film=true" in log
        assert f"audit_step={frames} size=1100x720" in log and "OIDN CUDA" in log
        assert output.is_file()
    else:
        contract.verify(root, frames, log)
        meta = contract.metadata(output)
        assert meta["plan"]["profile"]["seed"] == seed and meta["exposure_scale"] == 1
        assert meta["plan"]["size"] == list(SIZE) and not meta["automatic"]


def raw(exe, scene, root, camera, seed, frames):
    root.mkdir()
    eye, target, fov = camera
    run([exe, "--render", scene, root, "data", "--width", str(SIZE[0]), "--height", str(SIZE[1]),
         "--frames", str(frames), "--eye", *map(str, eye), "--target", *map(str, target),
         "--vertical-fov", str(fov), "--sample-stats", "--no-fast-bounce", "--bounce-cap", "8",
         "--sample-interfaces", "--transmission-budget", "8"], root, seed)
    verify_raw(root / "data", camera, seed, frames)


def verify_raw(root, camera, seed, frames, record=None):
    if record is None:
        record = read(root / "result.json")
    assert record["linear"] == "native-path-mean-before-reconstruction"
    assert record["stop_reason"] == "frame_cap" and record["frame_cap"] == frames
    assert record["product"] == "raw-path-statistics" and record["size"] == list(SIZE)
    assert record["frames"] == frames and record["seed"] == seed and record["variance"]
    assert record["bounce_cap"] == 8 and record["sample_interfaces"] and not record["fast_bounce"]
    assert record["transmission_budget"] == 8 and not (root / "display.png").exists()
    for key, value in zip(("eye", "target", "vertical_fov"), camera):
        np.testing.assert_allclose(record[key], value, rtol=1e-5, atol=1e-6)
    return root


def capture(args):
    root = args.out.resolve()
    root.mkdir(parents=True)
    if args.scene:
        scene, camera = args.scene.resolve(strict=True), json.loads(args.camera)
    else:
        scene, camera = fixture(root, metal=True), BENCH
    exe = args.exe.resolve(strict=True)
    old = args.baseline.resolve(strict=True) if args.baseline else None
    reference = args.reference.resolve(strict=True) if args.reference else root / "reference" / "data"
    write(root / "experiment.json", dict(scene=str(scene), camera=camera, frames=args.frames,
                                          seeds=SEEDS, reference=str(reference), high=args.high))
    if not args.reference:
        raw(exe, scene, root / "reference", camera, REF_SEED, args.high)
    verify_raw(reference, camera, REF_SEED, args.high)
    for i, seed in enumerate(SEEDS):
        # 两个旧入口分别实测，不能把旧 EXR 私下显影成所谓旧 PNG。
        pairs = [(old, "old", "png"), (old, "old-linear", "exr"), (exe, "new", "png")]
        if i % 2:
            pairs.reverse()
        for program, name, ext in pairs:
            if program:
                visual(program, scene, root / f"{name}-{seed}", camera, seed, args.frames, ext, name != "new")
        if not args.skip_raw:
            raw(exe, scene, root / f"raw-{seed}", camera, seed, args.frames)


# ROI 的左、上含，右、下不含。固定在参考画幅上，不能针对不同种子重新挑选。
BISTRO_ROIS = {"wall": (55, 120, 200, 510), "floor": (510, 490, 887, 670),
               "reflections": (315, 350, 750, 470), "lamp": (610, 163, 670, 172),
               "window": (894, 350, 979, 471)}
BENCH_ROIS = {"shadow": (475, 465, 620, 660), "metal": (165, 170, 468, 470),
              "glass": (674, 90, 938, 190), "lamp": (780, 196, 828, 236),
              "glint": (248, 230, 295, 277)}
LUMA = np.float32([.2126, .7152, .0722])


def rgb(path):
    data = OpenEXR.File(str(path)).channels()["RGB"].pixels
    assert data.shape == (*SIZE[::-1], 3) and np.isfinite(data).all(), path
    return data.astype(np.float32, copy=False)


def gradient(y):
    # 先抑制参考残余的单像素方差。只统计与参考同方向的边缘响应；噪声本身不算细节。
    smooth = nd.gaussian_filter(y, .9)
    return np.stack(np.gradient(smooth), axis=-1)


def candidate_peaks(ys, ref):
    # 先在全幅计算邻域再切 ROI，避免将矩形边界算成极大值。
    return ((ys == nd.maximum_filter(ys, (1, 5, 5)))
            & (ys > 1.35 * nd.gaussian_filter(ys, (0, 3, 3)))
            & (ys > 1.6 * nd.maximum_filter(ref, 3)))


def measure(ys, ref, boxes):
    peak = candidate_peaks(ys, ref)
    # 真高光也可能在空间上孤立。另报跨种子重复性、总能量，不直接等同于噪点。
    persistent = peak & (ys.min(axis=0) >= .55 * ys)
    # 单独计数比最亮邻居还亮一倍的孤峰。只描述空间形态，不作为裁剪阈值。
    ring = np.ones((1, 3, 3), dtype=bool)
    ring[0, 1, 1] = False
    isolated = peak & (ys > 2 * nd.maximum_filter(ys, footprint=ring))
    error = ys - ref
    texture = error - nd.gaussian_filter(error, (0, 1.5, 1.5))
    mean = ys.mean(axis=0)
    grad, ref_grad = gradient(mean), gradient(ref)
    deviation = ys.std(axis=0, ddof=1)
    stats = {}
    for key, (l, t, r, b) in boxes.items():
        roi = np.s_[t:b, l:r]
        area = ref[roi]
        norm = float(area.mean(dtype=np.float64))
        assert norm > 0, key
        energy = (ref_grad[roi] ** 2).sum(axis=-1)
        edges = energy >= np.percentile(energy, 90)
        power = float(energy[edges].sum(dtype=np.float64))
        transfer = float((grad[roi][edges] * ref_grad[roi][edges]).sum(dtype=np.float64))
        diff = error[:, t:b, l:r]
        stats[key] = dict(
            reference=norm, mean=float(mean[roi].mean(dtype=np.float64)),
            bias=float(diff.mean(dtype=np.float64)) / norm,
            mae=float(np.abs(diff).mean(dtype=np.float64)) / norm,
            seed_std=float(deviation[roi].mean(dtype=np.float64)) / norm,
            abs_bias_map=float(np.abs(mean[roi] - area).mean(dtype=np.float64)) / norm,
            highpass=float(np.abs(texture[:, t:b, l:r]).mean(dtype=np.float64)) / norm,
            edge_transfer=transfer / power if power else None,
            peaks=peak[:, t:b, l:r].sum(axis=(1, 2)).tolist(),
            repeated=persistent[:, t:b, l:r].sum(axis=(1, 2)).tolist(),
            isolated=isolated[:, t:b, l:r].sum(axis=(1, 2)).tolist(),
            bright_peaks=(peak[:, t:b, l:r] & (ys[:, t:b, l:r] > .01)).sum(axis=(1, 2)).tolist(),
            peak_energy=((ys[:, t:b, l:r] * peak[:, t:b, l:r]).mean(axis=(1, 2), dtype=np.float64) / norm).tolist(),
            per_seed_mae=(np.abs(diff).mean(axis=(1, 2), dtype=np.float64) / norm).tolist())
    return stats


def diagnostic(data, gain):
    # 只供对照的固定增益 sRGB 观察图，并非应用的显影函数或正式 PNG。
    x = np.clip(data * gain, 0, 1)
    return np.rint(255 * np.where(x <= .0031308, x * 12.92, 1.055 * x ** (1 / 2.4) - .055)).astype(np.uint8)


def cost(roots):
    runs = [read(d / "process.json") for d in roots]
    assert [e["seed"] for e in runs] == list(SEEDS)
    return dict(median_seconds=float(np.median([e["seconds"] for e in runs])),
                max_dedicated=max(e["sampled_dedicated"] for e in runs), runs=runs)


def display_stats(roots, frames):
    data = []
    for root in roots:
        image = contract.pixels(root / "photo.png")
        diff = np.abs(image - contract.pixels(root / f"scene-{frames}.png"))
        data.append(dict(mean_y=float((image @ LUMA).mean()),
                         pixels=int(np.any(diff, axis=-1).sum()), maximum=int(diff.max())))
    return data


def camera_matches(rotation, expected):
    # 四元数的正负号表示同一姿态；仅比较点积会错误放过非单位向量。
    a, b = np.asarray(rotation), np.asarray(expected)
    np.testing.assert_allclose(a, b if np.dot(a, b) >= 0 else -b, atol=1e-6)


def contact_probe(record):
    # 实验探针会改变积分。场景诊断还含各类耗时，不能直接比较整张表。
    info = dict(record["scene_diagnostics"])
    return {key: info[key] for key in ("contact_mode", "contact_static_enabled")}


def same_setup(actual, baseline, reuse):
    # 图像相同尺寸不保证物理可比。以旧采集的短程原始统计为参数锚，
    # 而不把可能含异常峰的旧长程图作为真值。现有记录没有网格内容哈希。
    for key in ("approx", "aperture", "uniform_sky", "surfaces", "pilot_frames", "linear"):
        assert actual[key] == baseline[key], (key, actual[key], baseline[key])
    assert contact_probe(actual) == contact_probe(baseline), "接触光探针配置不一致"
    for key in ("bounds", "orbit_distance"):
        np.testing.assert_allclose(actual[key], baseline[key], rtol=1e-6, atol=1e-6, err_msg=key)
    camera_matches(actual["orientation"], baseline["orientation"])
    transport = dict(baseline["transport"], indirect_reuse_requested=reuse,
                     indirect_reuse_available=reuse)
    assert actual["transport"] == transport, (actual["transport"], transport)


def compare_pair(y, other, boxes):
    # 配对误差按第二张的区域均值归一。无能量的 AOV 只报绝对差，不以极小数伪造比例。
    result = {}
    for key, (l, t, r, b) in boxes.items():
        a, z = y[t:b, l:r], other[t:b, l:r]
        den = float(z.mean(dtype=np.float64))
        delta = a.astype(np.float64) - z
        mae = float(np.abs(delta).mean())
        result[key] = dict(bias=float(delta.mean()) / den if den > 0 else None,
                           mae=mae / den if den > 0 else None, absolute_mae=mae,
                           maximum=float(a.max()), other_maximum=float(z.max()))
    return result


def variance_max(path):
    variance = rgb(path / "sample-variance.exr")
    assert variance.min() >= 0, path
    return float(variance.max())


def check_profile(profiles, name, path, profile):
    # 种子由调用方按采集顺序独立验证。其余字段包括所有生效的积分与显影参数。
    current = {k: v for k, v in profile.items() if k != "seed"}
    assert profiles.setdefault(name, current) == current, f"同组跨种子或进度配置不一致：{path}"


def references(exp, anchor, boxes, primary, extra, controls):
    """不同种子等权；同种子的关复用对照只做配对，不加入参考平均。"""
    roots = [primary or Path(exp["reference"]), *extra]
    if controls and len(roots) != len(controls):
        raise ValueError("每个参考种子需要且仅需要一个关闭间接复用的对照")
    def checked(paths, reuse):
        runs = {}
        for i, path in enumerate(paths):
            path = path.resolve(strict=True)
            info = read(path / "result.json")
            seed = info["seed"]
            if seed in SEEDS or seed in runs:
                raise ValueError(f"参考种子重叠：{seed}，{path}")
            if reuse and i == 0 and primary is None and seed != REF_SEED:
                raise ValueError(f"原采集参考的种子变更：{seed}")
            verify_raw(path, exp["camera"], seed, exp["high"], info)
            same_setup(info, anchor, reuse)
            if controls and not info["signals"]:
                raise ValueError(f"配对审计需要 --signals：{path}")
            runs[seed] = (path, info)
        return runs

    enabled, disabled = checked(roots, True), checked(controls, False)
    if controls and enabled.keys() != disabled.keys():
        raise ValueError(f"开关复用的种子不配对：{list(enabled)} / {list(disabled)}")
    audit = dict(method="same-engine-equal-weight", runs=[], cross_seed=[], paired=[])
    images = {}
    for seed, (path, info) in enabled.items():
        row = dict(seed=seed, frames=info["frames"], directory=str(path), transport=info["transport"],
                   render_ms=info["render_wait_ms"], through_write_ms=info["through_write_ms"])
        # 方差文件需能真实解码；时空复用造成样本相关，不能将 1/sqrt(N) 当成实测误差。
        row["variance_max"] = variance_max(path)
        row["contact_probe"] = contact_probe(info)
        audit["runs"].append(row)
        images[seed] = rgb(path / "sample-mean.exr")
        if not controls:
            continue
        other, off = disabled[seed]
        pair = dict(seed=seed, without_reuse=str(other), transport=off["transport"],
                    variance_max=variance_max(other), contact_probe=contact_probe(off),
                    render_ms=off["render_wait_ms"], through_write_ms=off["through_write_ms"])
        off_rgb = rgb(other / "sample-mean.exr")
        y, z = images[seed] @ LUMA, off_rgb @ LUMA
        pair["linear"] = compare_pair(y, z, boxes)
        pair["peaks"] = int(candidate_peaks(y[None], z).sum())
        sums = [np.zeros_like(images[seed]), np.zeros_like(off_rgb)]
        for name in ("diffuse", "specular", "direct", "emission"):
            left, right = (rgb(d / (name + ".exr")) for d in (path, other))
            sums[0] += left
            sums[1] += right
            a, b = left @ LUMA, right @ LUMA
            pair[name] = compare_pair(a, b, boxes)
            if name == "diffuse":
                pair["diffuse_outliers"] = {str(k): int((a > k * (b + .01)).sum()) for k in (5, 20, 100)}
        # 均值和四项分量在着色器内各自进行 f32 递推，允许舍入误差，拒绝跨帧拼接。
        for total, image, source in zip(sums, (images[seed], off_rgb), (path, other)):
            np.testing.assert_allclose(total, image, rtol=2e-4, atol=1e-7, err_msg=str(source))
        audit["paired"].append(pair)
    for i, seed in enumerate(images):
        for other in list(images)[:i]:
            stats = compare_pair(images[seed] @ LUMA, images[other] @ LUMA, boxes)
            audit["cross_seed"].append(dict(seed=seed, versus=other, regions=stats))
    return np.mean(list(images.values()), axis=0, dtype=np.float64).astype(np.float32), audit


def report(root, base, args):
    exp = read(root / "experiment.json")
    prior = read(base / "experiment.json")
    assert exp == prior and tuple(exp["seeds"]) == SEEDS, "不能拼接不同场景、机位、参考或帧数"
    frames, camera = exp["frames"], exp["camera"]
    out = args.report_dir or root
    if (out / "quality.json").exists() or any((out / name).exists() for name in ("actual.png", "comparison.png")):
        raise FileExistsError(f"已有报告或对照图：{out}，请换用新的 --report-dir")
    boxes = {"full": (0, 0, *SIZE)}
    if camera == BISTRO:
        boxes.update(BISTRO_ROIS)
    elif camera == BENCH:
        boxes.update(BENCH_ROIS)
    anchor = read(base / f"raw-{SEEDS[0]}" / "data/result.json")
    ref_data, audit = references(exp, anchor, boxes, args.reference, args.additional_reference, args.without_reuse)
    ref = ref_data @ LUMA
    groups = {k: [base / f"{k}-{s}" for s in SEEDS] for k in ("old", "old-linear", "raw")}
    if base != root:
        groups["unified"] = [base / f"new-{s}" for s in SEEDS]
    groups["new"] = [root / f"new-{s}" for s in SEEDS]
    if base != root and any((root / f"raw-{s}").exists() for s in SEEDS):
        groups["new-raw"] = [root / f"raw-{s}" for s in SEEDS]
    paths, profiles = {}, {}
    for name, dirs in groups.items():
        if name == "old-linear":
            paths["old"] = [d / "photo.exr" for d in dirs]
        elif name in ("raw", "new-raw"):
            paths[name] = []
            for d, seed in zip(dirs, SEEDS):
                data = d / "data"
                record = read(data / "result.json")
                verify_raw(data, camera, seed, frames, record)
                same_setup(record, anchor, True)
                variance_max(data)
                paths[name].append(data / "sample-mean.exr")
        elif name != "old":
            for step in ((0, frames // 2, frames) if name == "new" else (frames,)):
                sources = [d / f"published-{step}.exr" for d in dirs]
                for path, seed in zip(sources, SEEDS):
                    head = contract.metadata(path.with_suffix(".png"))
                    assert head == contract.linear(path)[0]
                    assert head["stamp"]["accumulated"] == 128 + step
                    assert head["plan"]["profile"]["seed"] == seed
                    assert head["exposure_scale"] == 1 and not head["automatic"]
                    np.testing.assert_allclose(head["plan"]["eye"], camera[0], atol=1e-5)
                    np.testing.assert_allclose(head["plan"]["vertical_fov"], camera[2], rtol=1e-5)
                    plan = head["plan"]
                    camera_matches(plan["rotation"], anchor["orientation"])
                    assert plan["size"] == list(SIZE)
                    np.testing.assert_allclose(plan["orbit_distance"], anchor["orbit_distance"], atol=1e-6)
                    check_profile(profiles, name, path, plan["profile"])
                paths[f"{name}-{128 + step}"] = sources
    if "unified" in profiles:
        # 最初统一版尚无静止传感器。只允许这个预期的重建差异，且保留两组原配置。
        prior_profile = dict(profiles["unified"])
        if "progressive_sensor" not in prior_profile and "progressive_sensor" in profiles["new"]:
            assert profiles["new"]["progressive_sensor"] is True
            prior_profile["progressive_sensor"] = True
        assert prior_profile == profiles["new"], "跨版本有未声明的成像配置变更"
    summary = dict(experiment=exp, regions=boxes, baseline=str(base), references=audit, profiles=profiles,
                   process={k: cost(v) for k, v in groups.items()},
                   png={k: display_stats(v, frames) for k, v in groups.items()
                        if k in ("old", "unified", "new")}, linear={})
    # 实际 PNG 对照和固定增益诊断图分开。全图不缩放，第一种子，左右顺序写入报告。
    gain = 128 if camera == BISTRO else 1
    summary["diagnostic_gain"] = gain
    columns = ["old", "new", "reference"]
    summary["diagnostic_order"] = columns
    outputs = [contract.pixels(groups[k][0] / "photo.png").astype(np.uint8) for k in columns[:2]]
    out.mkdir(parents=True, exist_ok=True)
    Image.fromarray(np.hstack(outputs)).save(out / "actual.png")
    crops = [diagnostic(rgb(paths[k][0]), gain) for k in ("old", f"new-{128+frames}")]
    Image.fromarray(np.hstack([*crops, diagnostic(ref_data, gain)])).save(out / "comparison.png")
    for name, files in paths.items():
        stats = measure(np.stack([rgb(f) @ LUMA for f in files]), ref, boxes)
        summary["linear"][name] = stats
        for region, a in stats.items():
            print(name, region, "bias/mae/std/hp %",
                  *[round(100*a[k], 3) for k in ("bias", "mae", "seed_std", "highpass")],
                  "edge", a["edge_transfer"], "peaks", a["peaks"])
    write(out / "quality.json", summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["capture", "report"])
    parser.add_argument("out", type=Path)
    parser.add_argument("--scene", type=Path, help="指定真实场景，否则生成曲面、玻璃、金属和小发光面")
    parser.add_argument("--camera", default=json.dumps(BISTRO))
    parser.add_argument("--exe", type=Path, default=Path("target/release/rayweft-view.exe"))
    parser.add_argument("--comparison", type=Path, help="同配置的旧版、原始均值及统一初版采集目录")
    parser.add_argument("--baseline", type=Path, help="加了实窗观测的 α103 程序")
    parser.add_argument("--frames", type=int, default=256)
    parser.add_argument("--reference", type=Path, help="采集复用 854217 参考，或报告时统一指定主参考")
    parser.add_argument("--additional-reference", type=Path, action="append", default=[], help="额外独立种子的高采样目录，可重复")
    parser.add_argument("--without-reuse", type=Path, action="append", default=[], help="关闭间接复用的配对目录，可重复，按种子匹配")
    parser.add_argument("--report-dir", type=Path, help="报告和对照图输出目录，不覆盖归档")
    parser.add_argument("--high", type=int, default=4096)
    parser.add_argument("--skip-raw", action="store_true")
    args = parser.parse_args()
    if not __debug__:
        parser.error("质量验收需要 Python 断言，不能使用 -O")
    if args.action == "capture":
        if args.additional_reference or args.without_reuse or args.report_dir:
            parser.error("多参考和报告输出目录只用于 report")
        capture(args)
    else:
        report(args.out.resolve(), (args.comparison or args.out).resolve(), args)


if __name__ == "__main__":
    main()
