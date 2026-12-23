"""以真实 MCP stdio 调用同一个硬件光追宿主。输出目录及输入模型由启动方授权。"""

import argparse
import json
import subprocess
from pathlib import Path


def run(args):
    process = subprocess.Popen(
        [
            args.exe.resolve(),
            "--mcp",
            "--headless",
            args.model.resolve(),
            args.root.resolve(),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    )

    def request(idx, method, params):
        msg = {"jsonrpc": "2.0", "method": method, "params": params}
        if idx is not None:
            msg["id"] = idx
        process.stdin.write(json.dumps(msg).encode() + b"\n")
        process.stdin.flush()
        if idx is None:
            return None
        for line in process.stdout:
            reply = json.loads(line)
            if reply.get("id") == idx:
                if "error" in reply:
                    raise RuntimeError(reply["error"])
                return reply["result"]
        raise RuntimeError("MCP 连接中断")

    try:
        request(
            1,
            "initialize",
            {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "rayweft-film", "version": "1"},
            },
        )
        request(None, "notifications/initialized", {})
        opts = {
            key: getattr(args, key)
            for key in (
                "name",
                "width",
                "tile",
                "reverse_tiles",
                "cache_pilot",
                "cache_audit",
                "cache_queue",
                "verify_order",
                "halo",
                "compare_tile",
                "height",
                "frames",
                "budget_ms",
                "surfaces",
                "signals",
                "eye",
                "target",
                "orientation",
                "orbit_distance",
                "shot",
                "near_clip",
                "focal_mm",
                "vertical_fov",
                "uniform_sky",
                "bounce_cap",
                "fast_bounce",
                "sample_interfaces",
                "transmission_budget",
                "sample_stats",
                "pilot_frames",
                "aperture",
            )
        }
        jobs = [opts]
        modes = sum((args.abba, args.abba_transmission, args.abba_photo))
        if modes:
            if modes > 1:
                raise ValueError("一次只能比较一个变量")
            if not args.sample_stats or args.tile or args.pilot_frames:
                raise ValueError("ABBA 要求整帧原生统计，不能排除预热帧")
            if args.abba and not args.aperture:
                raise ValueError("采光口对照需要 aperture")
            if args.abba_transmission and not (
                args.sample_interfaces and args.transmission_budget
            ):
                raise ValueError("透射对照需要常规界面和非零透射预算")
            if args.abba_photo:
                if (
                    args.aperture
                    or args.bounce_cap is not None
                    or args.fast_bounce is not None
                    or args.sample_interfaces
                    or args.transmission_budget
                ):
                    raise ValueError("整档比较不能另指定反弹、采光口或透射策略")
                # 仅比较积分器，A/B都累积原生路径均值，不比较显示重建或离线降噪。
                cases = {
                    "A": {
                        "bounce_cap": 4,
                        "fast_bounce": True,
                        "sample_interfaces": False,
                        "transmission_budget": 0,
                    },
                    "B": {
                        "bounce_cap": 8,
                        "fast_bounce": False,
                        "sample_interfaces": True,
                        "transmission_budget": 8,
                    },
                }
            else:
                field = "transmission_budget" if args.abba_transmission else "aperture"
                cases = {
                    "A": {field: 0 if args.abba_transmission else None},
                    "B": {field: opts[field]},
                }
            # 仅首次 8 帧用于编译公共变体，不参与比较。A/B 都重建同一个场景，不能继承对方的历史。
            jobs = [
                {**opts, "name": args.name + "-warm", "frames": 8, "budget_ms": None}
            ]
            for i, case in enumerate("ABBA"):
                jobs.append(
                    {
                        **opts,
                        "name": f"{args.name}-{i}{case}",
                        **cases[case],
                    }
                )
        if args.sweep_ms:
            if not modes or args.budget_ms is not None:
                raise ValueError("预算阶梯仅用于ABBA，不能与单次预算并用")
            if len(set(args.sweep_ms)) != len(args.sweep_ms) or min(args.sweep_ms) <= 0:
                raise ValueError("预算必须为互异正整数")
            # 共用设备预热，但每个阶梯、每次重复均重建历史。
            jobs = jobs[:1] + [
                {
                    **job,
                    "name": f"{args.name}-{ms}-{job['name'].rsplit('-', 1)[1]}",
                    "budget_ms": ms,
                }
                for ms in args.sweep_ms
                for job in jobs[1:]
            ]
        for idx, job in enumerate(jobs, 2):
            result = request(
                idx, "tools/call", {"name": "render_frame", "arguments": job}
            )
            if result.get("isError"):
                raise RuntimeError(result["content"])
            record = json.loads(result["content"][0]["text"])
            print(json.dumps(record, ensure_ascii=False), flush=True)
            folder = args.root / job["name"]
            if args.signals:
                channels = (
                    ["sample-mean", "sample-variance", "direct"]
                    if args.sample_stats
                    else ["linear"]
                )
                for channel in [*channels, "diffuse", "specular", "emission"]:
                    with (folder / (channel + ".exr")).open("rb") as image:
                        if image.read(4) != bytes.fromhex("762f3101"):
                            raise ValueError("EXR 格式错误")
    finally:
        process.stdin.close()
        code = process.wait(timeout=90)
        if code:
            raise RuntimeError(f"渲染器退出码: {code}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", type=Path)
    parser.add_argument("root", type=Path)
    parser.add_argument("name")
    parser.add_argument(
        "--exe", type=Path, default=Path("target/release/rayweft-view.exe")
    )
    parser.add_argument("--width", type=int, default=640)
    parser.add_argument("--height", type=int, default=360)
    parser.add_argument("--frames", type=int, default=16)
    parser.add_argument("--signals", action="store_true")
    parser.add_argument("--eye", nargs=3, type=float)
    parser.add_argument("--target", nargs=3, type=float)
    parser.add_argument("--orientation", nargs=4, type=float, help="相机世界四元数 xyzw")
    parser.add_argument("--orbit-distance", type=float, help="轨道中心距离（米）")
    parser.add_argument("--shot", type=int, help="从 1 开始的文档机位")
    parser.add_argument("--near-clip", type=float, help="沿光轴的近裁距离（米）")
    parser.add_argument("--focal-mm", type=float, help="焦距（毫米），与 --vertical-fov 二选一")
    parser.add_argument("--uniform-sky", type=float)
    parser.add_argument("--bounce-cap", type=int, choices=range(1, 9))
    parser.add_argument("--sample-stats", action="store_true")
    parser.add_argument("--pilot-frames", type=int, default=0)
    parser.add_argument("--aperture", nargs=10, type=float)
    parser.add_argument("--budget-ms", type=int)
    parser.add_argument("--abba", action="store_true")
    parser.add_argument(
        "--abba-photo",
        action="store_true",
        help="比较4跳快速与8跳逐界面成片积分，不含降噪",
    )
    parser.add_argument(
        "--fast-bounce", action=argparse.BooleanOptionalAction, default=None
    )
    parser.add_argument(
        "--surfaces",
        type=lambda path: json.loads(Path(path).read_text(encoding="utf-8-sig")),
        default=[],
    )
    parser.add_argument("--tile", type=int)
    parser.add_argument("--reverse-tiles", action="store_true")
    parser.add_argument("--cache-pilot", type=int, default=0)
    parser.add_argument("--cache-audit", action="store_true", help="逐遍核对冻结的先导缓存")
    parser.add_argument("--cache-queue", action="store_true", help="配合 --cache-audit 保存先导末帧入队记录")
    parser.add_argument("--verify-order", action="store_true")
    parser.add_argument("--halo", type=int, default=0)
    parser.add_argument("--compare-tile", type=int)
    parser.add_argument(
        "--sample-interfaces",
        action="store_true",
        help="介质界面按常规 BSDF 积分，计入反弹上限",
    )
    parser.add_argument(
        "--transmission-budget",
        type=int,
        choices=range(17),
        default=0,
        help="常规界面采样下，离散透射可额外使用的反弹次数",
    )
    parser.add_argument(
        "--abba-transmission",
        action="store_true",
        help="同进程ABBA比较零与指定透射预算",
    )
    parser.add_argument(
        "--sweep-ms", type=int, nargs="+", help="多个毫秒预算，各执行一组常驻ABBA"
    )
    parser.add_argument(
        "--vertical-fov", type=float, help="垂直视角，5至120度；默认45度"
    )
    run(parser.parse_args())
