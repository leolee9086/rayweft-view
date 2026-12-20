"""从待测发行包启动真实增强，跨块历史不可用时须报错且不写文件。"""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from check_mesh_instances import fixture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True, help="已完整解压的发行程序")
    parser.add_argument("--output", type=Path, required=True, help="新 PNG 路径")
    parser.add_argument("--model-dir", type=Path, help="已安装的 NR 模型目录")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    output = args.output.absolute()
    if output.exists() or output.suffix.lower() != ".png":
        parser.error("请提供不存在的 PNG 文件名")
    model = args.model_dir or Path(os.environ["LOCALAPPDATA"]) / "Rayweft/Models/NR-310.8.0"
    if not (model / "manifest.json").is_file():
        parser.error("没有可用的本机模型；请用 --model-dir 指定已安装模型")
    # 必须加载待测包自己的桥和着色器，不借用开发机上的其他运行库。
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("RAYWEFT_TEST_", "RAYWEFT_NR_"))}
    env.update(RAYWEFT_OPEN_NR="1", RAYWEFT_NR_MODEL=str(model.resolve()),
               RAYWEFT_TEST_SIZE="2560x1697", RAYWEFT_TEST_ENHANCED="1",
               RAYWEFT_TEST_FRAMES="4", RAYWEFT_TEST_PHOTO=str(output))
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        run = subprocess.run([exe, "--smoke-rt", fixture(Path(work))], env=env,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
        log = run.stdout.decode("utf-8", errors="replace")
        print(log, flush=True)
        if run.returncode == 0 or output.exists():
            raise RuntimeError("增强跨块误报成功，或残留了未获授权的替代成片")
        if "inference=true" not in log or "增强插件不支持跨块历史" not in log:
            raise RuntimeError("须先成功运行增强视口，再由跨块能力检查明确拒绝出图")
        print("enhanced_paging_rejected", run.returncode)


if __name__ == "__main__":
    main()
