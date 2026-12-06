#!/usr/bin/env python3
"""在 QEMU 中运行 FocOS 启动冒烟验收（支持指定内存大小，默认验证 128M 与 1G）。"""
import argparse
import hashlib
import os
import pathlib
import shlex
import shutil
import subprocess
import sys
import tempfile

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
        lines = result.stdout.splitlines()
        for marker in ("FocOS exec /sbin/init cwd=/", "FocOS init exit=0"):
            if lines.count(marker) != 1:
                raise ValueError(f"expected exactly one {marker}")
    except ValueError as error:
        write_log(log, version, command, result.stdout, f"FAIL: {error}")
        sys.exit(f"FAIL: {error} ({mem}); see {log}")
    write_log(log, version, command, result.stdout, "PASS")
    print(f"PASS: BOOT-001 ({mem}, {version}); log: {log}")


def run_blk_smoke(mem="128M"):
    """挂载专用 1 MiB VirtIO-MMIO 测试盘，验证读写、边界与宿主机落盘持久化。"""
    if not ELF.is_file():
        sys.exit("FAIL: kernel ELF missing; run make build")
    log = EVIDENCE_DIR / "blk-qemu-rv.log"
    expected_sec1 = bytearray(512)
    expected_sec1[:16] = b"FOCOS_BLK_WRIT01"
    for i in range(512 - 16):
        expected_sec1[16 + i] = (i * 7 + 3) & 0xFF

    with tempfile.TemporaryDirectory() as tmpdir:
        disk = pathlib.Path(tmpdir) / "virtio-test.img"
        img = bytearray(1024 * 1024)
        img[:16] = b"FOCOS_BLK_TEST00"
        disk.write_bytes(img)

        command = [
            "qemu-system-riscv64", "-machine", "virt", "-bios", "default",
            "-m", mem, "-smp", "1", "-nographic", "-no-reboot",
            "-drive", f"file={disk},if=none,format=raw,id=x0",
            "-device", "virtio-blk-device,drive=x0,bus=virtio-mmio-bus.0",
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
            sys.exit(f"FAIL: IO-001 (virtio-blk) timed out; see {log}")
        try:
            validate_result(result.stdout, result.returncode)
            if result.stdout.splitlines().count("FOCOS_BLK_OK") != 1:
                raise ValueError("expected exactly one standalone FOCOS_BLK_OK")
            persisted = disk.read_bytes()[512:1024]
            if persisted != bytes(expected_sec1):
                raise ValueError("virtio-blk sector 1 was not persisted to disk image")
        except ValueError as error:
            write_log(log, version, command, result.stdout, f"FAIL: {error}")
            sys.exit(f"FAIL: {error}; see {log}")
        write_log(log, version, command, result.stdout, "PASS")
        print(f"PASS: IO-001 virtio-blk ({mem}, {version}); log: {log}")


def _find_e2fs_tool(name):
    found = shutil.which(name)
    if found:
        return found
    for prefix in ("/usr/sbin", "/sbin"):
        candidate = pathlib.Path(prefix) / name
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    sys.exit(f"FAIL: required tool {name} not found in PATH or /sbin")


def run_ext4_smoke(mem="128M"):
    """挂载宿主机 mkfs.ext4 镜像，验证 VirtIO-MMIO 可读写 Ext4、重命名、删除、e2fsck 与落盘。"""
    if not ELF.is_file():
        sys.exit("FAIL: kernel ELF missing; run make build")
    log = EVIDENCE_DIR / "ext4-qemu-rv.log"
    mkfs_ext4 = _find_e2fs_tool("mkfs.ext4")
    e2fsck = _find_e2fs_tool("e2fsck")
    debugfs = _find_e2fs_tool("debugfs")

    expected_payload = bytes(((i * 11 + 5) & 0xFF) for i in range(8192))

    with tempfile.TemporaryDirectory() as tmpdir:
        tmp = pathlib.Path(tmpdir)
        seed_dir = tmp / "seed"
        seed_dir.mkdir()
        (seed_dir / ".focos_ext4_test").write_text("1\n", encoding="utf-8")
        (seed_dir / "seed.txt").write_text("FOCOS_EXT4_SEED_V1\n", encoding="utf-8")

        disk = tmp / "ext4-test.img"
        with disk.open("wb") as f:
            f.truncate(8 * 1024 * 1024)
        subprocess.run(
            [mkfs_ext4, "-q", "-F", "-b", "4096", "-d", str(seed_dir), str(disk)],
            check=True,
        )

        command = [
            "qemu-system-riscv64", "-machine", "virt", "-bios", "default",
            "-m", mem, "-smp", "1", "-nographic", "-no-reboot",
            "-drive", f"file={disk},if=none,format=raw,id=x0",
            "-device", "virtio-blk-device,drive=x0,bus=virtio-mmio-bus.0",
            "-append", "focos.ext4-smoke",
            "-kernel", str(ELF),
        ]
        version = subprocess.check_output(
            [command[0], "--version"], text=True,
        ).splitlines()[0]
        try:
            result = subprocess.run(
                command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, timeout=30, check=False,
            )
        except subprocess.TimeoutExpired as error:
            output = error.stdout or b""
            if isinstance(output, bytes):
                output = output.decode(errors="replace")
            write_log(log, version, command, output, "TIMEOUT")
            sys.exit(f"FAIL: EXT4-001 timed out; see {log}")
        try:
            validate_result(result.stdout, result.returncode)
            if result.stdout.splitlines().count("FOCOS_EXT4_OK") != 1:
                raise ValueError("expected exactly one standalone FOCOS_EXT4_OK")
            fsck = subprocess.run(
                [e2fsck, "-fn", str(disk)],
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            if fsck.returncode != 0:
                raise ValueError(f"e2fsck failed ({fsck.returncode}): {fsck.stdout}")
            persisted = subprocess.check_output(
                [debugfs, "-R", "cat /out/renamed.txt", str(disk)],
                stderr=subprocess.DEVNULL,
            )
            if persisted != expected_payload:
                raise ValueError(
                    f"persisted /out/renamed.txt mismatch (len={len(persisted)})"
                )
        except ValueError as error:
            write_log(log, version, command, result.stdout, f"FAIL: {error}")
            sys.exit(f"FAIL: {error}; see {log}")
        write_log(log, version, command, result.stdout, "PASS")
        print(f"PASS: EXT4-001 virtio-ext4 ({mem}, {version}); log: {log}")

        # 回归：未带 `.focos_ext4_test` 标记的镜像运行 focos.ext4-smoke 后 SHA-256 必须完全不变。
        unmarked_dir = tmp / "unmarked_seed"
        unmarked_dir.mkdir()
        (unmarked_dir / "keep.txt").write_text("do-not-touch\n", encoding="utf-8")
        unmarked_disk = tmp / "ext4-unmarked.img"
        with unmarked_disk.open("wb") as f:
            f.truncate(8 * 1024 * 1024)
        subprocess.run(
            [mkfs_ext4, "-q", "-F", "-b", "4096", "-d", str(unmarked_dir), str(unmarked_disk)],
            check=True,
        )
        before_sha = hashlib.sha256(unmarked_disk.read_bytes()).hexdigest()
        unmarked_cmd = [
            "qemu-system-riscv64", "-machine", "virt", "-bios", "default",
            "-m", mem, "-smp", "1", "-nographic", "-no-reboot",
            "-drive", f"file={unmarked_disk},if=none,format=raw,id=x0",
            "-device", "virtio-blk-device,drive=x0,bus=virtio-mmio-bus.0",
            "-append", "focos.ext4-smoke",
            "-kernel", str(ELF),
        ]
        unmarked_res = subprocess.run(
            unmarked_cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, timeout=30, check=False,
        )
        validate_result(unmarked_res.stdout, unmarked_res.returncode)
        if "FOCOS_EXT4_OK" in unmarked_res.stdout:
            sys.exit("FAIL: unmarked ext4 image unexpectedly triggered FOCOS_EXT4_OK")
        after_sha = hashlib.sha256(unmarked_disk.read_bytes()).hexdigest()
        if after_sha != before_sha:
            sys.exit(
                f"FAIL: unmarked ext4 image SHA-256 changed ({before_sha} -> {after_sha})"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mem", action="append", dest="mems",
        help="QEMU 内存大小（可重复指定，默认同时验证 128M 与 1G）",
    )
    parser.add_argument(
        "--no-blk", action="store_true",
        help="跳过 VirtIO-MMIO 块设备读写与落盘验收",
    )
    parser.add_argument(
        "--no-ext4", action="store_true",
        help="跳过 VirtIO-MMIO Ext4 读写与 e2fsck 持久化验收",
    )
    args = parser.parse_args()
    for mem in (args.mems or ["128M", "1G"]):
        run_boot(mem)
    if not args.no_blk:
        run_blk_smoke()
    if not args.no_ext4:
        run_ext4_smoke()


if __name__ == "__main__":
    main()
