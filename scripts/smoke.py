#!/usr/bin/env python3
"""在 QEMU 中运行 FocOS 启动冒烟验收（支持指定内存大小，默认验证 128M 与 1G）。"""
import argparse
import hashlib
import pathlib
import shlex
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
ELF = ROOT / "target/riscv64gc-unknown-none-elf/release/focos-kernel"
EVIDENCE_DIR = ROOT / "target/evidence"


def validate_result(output, returncode):
    """核对退出状态、无 panic 且唯一包含 FOCOS_BOOT_OK。"""
    if returncode != 0:
        raise ValueError(f"QEMU exited with status {returncode}")
    if "FOCOS_PANIC" in output:
        raise ValueError("kernel reported FOCOS_PANIC")
    lines = output.splitlines()
    if output.count("FOCOS_BOOT_OK") != 1 or lines.count("FOCOS_BOOT_OK") != 1:
        raise ValueError("expected exactly one standalone FOCOS_BOOT_OK")


def write_log(path, version, command, output, result):
    """保存源码版本、ELF 摘要、完整命令及运行输出。"""
    source = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True,
    ).strip()
    dirty = subprocess.check_output(
        ["git", "status", "--porcelain"], cwd=ROOT, text=True,
    ).strip()
    digest = hashlib.sha256(ELF.read_bytes()).hexdigest()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        f"Source: {source}{' (dirty)' if dirty else ''}\n"
        f"ELF SHA256: {digest}\n{version}\n"
        f"Command: {shlex.join(command)}\nResult: {result}\n\n{output}",
        encoding="utf-8",
    )


def run_boot(mem="128M"):
    """在单核 QEMU 中运行内核并保存证据日志。"""
    if not ELF.is_file():
        sys.exit("FAIL: kernel ELF missing; run make build")
    log = EVIDENCE_DIR / f"boot-qemu-rv-{mem.lower()}.log"
    command = [
        "qemu-system-riscv64", "-machine", "virt", "-bios", "default",
        "-m", mem, "-smp", "1", "-nographic", "-no-reboot",
        "-kernel", str(ELF),
    ]
    version = subprocess.check_output(
        [command[0], "--version"], text=True,
    ).splitlines()[0]
    try:
        result = subprocess.run(
            command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, timeout=20, check=False,
        )
    except subprocess.TimeoutExpired as error:
        output = error.stdout or b""
        if isinstance(output, bytes):
            output = output.decode(errors="replace")
        write_log(log, version, command, output, "TIMEOUT")
        sys.exit(f"FAIL: BOOT-001 ({mem}) timed out; see {log}")
    try:
        validate_result(result.stdout, result.returncode)
    except ValueError as error:
        write_log(log, version, command, result.stdout, f"FAIL: {error}")
        sys.exit(f"FAIL: {error} ({mem}); see {log}")
    write_log(log, version, command, result.stdout, "PASS")
    print(f"PASS: BOOT-001 ({mem}, {version}); log: {log}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mem", action="append", dest="mems",
        help="QEMU 内存大小（可重复指定，默认同时验证 128M 与 1G）",
    )
    args = parser.parse_args()
    for mem in (args.mems or ["128M", "1G"]):
        run_boot(mem)


if __name__ == "__main__":
    main()
