"""构建时将固定的 sm_89 PTX 转为本机可选模块；不安装工具，不改变上游 PTX。"""
import argparse
import hashlib
import os
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def compile_one(src: Path) -> None:
    # 与上游 std::ifstream 的 Windows 文本模式和末尾 NUL 一致。
    code = src.read_text(encoding="ascii").encode("ascii") + bytes(1)
    key = hashlib.sha256(code).hexdigest().upper()
    # 用独立临时目录避免两个本机构建同时改写同一个文件。
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        cubin = Path(tmp) / "module.cubin"
        subprocess.run([args.ptxas, "-arch=sm_89", src, "-o", cubin], check=True)
        data = cubin.read_bytes()
        if not data.startswith(b"\x7fELF"):
            raise ValueError(src)
        package = Path(tmp) / "module.bin"
        package.write_bytes(hashlib.sha256(data).hexdigest().upper().encode() + data)
        os.replace(package, dest / (key + ".bin"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("--ptxas", required=True, type=Path)
    args = parser.parse_args()
    dest = args.build / "sm_89"
    dest.mkdir(exist_ok=True)
    modules = list((args.build / "ptx").glob("*.ptx"))
    if not modules:
        parser.error("missing build/ptx")
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(compile_one, modules))
    print(f"compiled={len(modules)}")
