#!/usr/bin/env python3
"""Boot the visionfive2 ELF on QEMU virt and verify the separate U-Boot Image."""

import asyncio
import hashlib
import re
import shlex
import subprocess
import tempfile
from pathlib import Path

import fat32_cache_bench as bench
from pack_riscv_image import IMAGE_HEADER, KERNEL_BASE, flat_image
from process_smoke import console_session
from smoke import EVIDENCE_DIR, ROOT, validate_result

ELF = ROOT / "target/vf2/focos-vf2.elf"
IMAGE = ELF.with_suffix(".bin")
TEXT_OFFSET = 0x4020_0000
VF2_DRAM_BASE = 0x4000_0000


def main():
    command = [
        "qemu-system-riscv64", "-machine", "virt", "-bios", "default",
        "-m", "256M", "-smp", "2", "-nographic", "-no-reboot",
        "-kernel", str(ELF), "-append", "focos.check-irq focos.user-init=/sbin/boardcheck",
    ]
    log = EVIDENCE_DIR / "vf2-qemu-sim.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    evidence = [
        "QEMU virt simulation of the visionfive2 build.",
        "Physical JH7110 cold boot: pending hardware connection.",
        f"Command: {shlex.join(command)}",
    ]
    output = ""
    try:
        elf = ELF.read_bytes()
        image = IMAGE.read_bytes()
        if image != flat_image(elf, TEXT_OFFSET):
            raise ValueError("flat Image differs from ELF PT_LOAD data")
        text_offset = IMAGE_HEADER.unpack_from(image)[2]
        if VF2_DRAM_BASE + text_offset != KERNEL_BASE:
            raise ValueError("incorrect U-Boot booti relocation address")
        evidence.extend([
            f"ELF SHA256: {hashlib.sha256(elf).hexdigest()}",
            f"Image SHA256: {hashlib.sha256(image).hexdigest()}",
            f"Image matches ELF PT_LOAD bytes; booti relocation: {VF2_DRAM_BASE:#x} + {text_offset:#x} = {KERNEL_BASE:#x}",
            subprocess.check_output([command[0], "--version"], text=True).splitlines()[0],
        ])
        result = asyncio.run(console_session(
            command, [(b"BOARDCHECK_UART_READY", b"vf2-uart-ping\n")], timeout=30,
        ))
        output = result.stdout
        validate_result(output, result.returncode)
        lines = output.splitlines()
        for marker in ("BOARDCHECK_UART_READY", "BOARDCHECK_UART_RX:vf2-uart-ping", "BOARDCHECK_PASS"):
            if lines.count(marker) != 1:
                raise ValueError(f"expected one standalone {marker}")
        if not any(line.startswith("FocOS uart: compat=ns16550a base=0x10000000 ")
                   and line.endswith(" irq=masked") for line in lines):
            raise ValueError("missing own UART with IRQ masked")
        for marker in ("FocOS board: platform=visionfive2 hart=", "timer: pending masked and delivered",
                       "BOARDCHECK_TIMER_OK delta_ns="):
            if marker not in output:
                raise ValueError(f"missing {marker}")
        if not re.search(r"^FocOS tasks: preemptions=[1-9][0-9]*\r?$", output, re.MULTILINE):
            raise ValueError("no user task preemption observed")
        # Two independent VMs share only the backing FAT32 image.
        with tempfile.TemporaryDirectory(prefix="focos-sdcheck-") as directory:
            contest = Path(directory) / "contest.img"
            with contest.open("wb") as stream:
                stream.truncate(32 << 20)
            subprocess.run(["mkfs.ext4", "-q", "-F", "-b", "4096", str(contest)], check=True)
            disk = Path(directory) / "fat.img"
            with disk.open("wb") as stream:
                stream.truncate(64 << 20)
            subprocess.run(["mkfs.fat", "-F", "32", str(disk)], check=True)
            def boot_disk(bootargs, image):
                nonlocal output
                cmd = command[:-1] + [
                    bootargs,
                    "-drive", f"file={contest},format=raw,if=none,id=contest,readonly=on",
                    "-device", "virtio-blk-device,drive=contest,bus=virtio-mmio-bus.0",
                    "-drive", f"file={image},format=raw,if=none,id=sdtest",
                    "-device", "virtio-blk-device,drive=sdtest,bus=virtio-mmio-bus.1",
                ]
                result = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                        text=True, timeout=30)
                output += f"\n{shlex.join(cmd)}\n{result.stdout}"
                validate_result(result.stdout, result.returncode)
                return result.stdout

            for mode, action in [("write-fat32", "WRITE_SYNC"), ("verify-fat32", "VERIFY")]:
                serial = boot_disk(f"focos.user-init=/sbin/sdcheck -- --mode={mode} --dev=vda2", disk)
                marker = f"SDCHECK_FAT32_{action}_OK dev=vda2 bytes=24576"
                if serial.splitlines().count(marker) != 1:
                    raise ValueError(f"expected one standalone {marker}")
                print(marker)

            # vda is Ext4. Dropping argv[1] would mount it as FAT and fail.
            corpus_disk = Path(directory) / "corpus.img"
            bench.build_fat32_image(corpus_disk)
            corpus = b"".join(bench.corpus_chunks(bench.CORPUS_BYTES))
            params = {"requests": 4, "req_bytes": 4096}
            checksums = {
                name: bench.boundary_checksum(corpus, bench.workload_offsets(name, **params),
                                              params["req_bytes"])
                for name in bench.WORKLOADS
            }
            cases = [
                ("--ab-rounds=2", bench.interleaved_schedule(2, 0, 512)),
                ("--curve-rounds=3 --schedule=0,8,16", bench.capacity_schedule(3, [0, 8, 16])),
            ]
            for flags, schedule in cases:
                serial = boot_disk(
                    f"focos.user-init=/sbin/fatbench -- --dev=vda2 --requests=4 {flags}",
                    corpus_disk,
                )
                for seq, (batch, entry) in enumerate(
                        zip(bench.parse_serial(serial), schedule, strict=True), 1):
                    list(bench.collect_batch(batch, entry, seq, params, checksums))
                print(f"PASS: fatbench --dev=vda2 {flags}")
        status = "PASS"
    except subprocess.TimeoutExpired as err:
        output = (err.stdout or b"").decode(errors="replace")
        status = "FAIL: QEMU timed out"
    except (OSError, ValueError, subprocess.CalledProcessError) as err:
        status = f"FAIL: {err}"

    evidence.append(f"Result: {status}")
    log.write_text("\n".join(evidence) + "\n\n" + output, encoding="utf-8")
    if status != "PASS":
        raise SystemExit(f"{status}; see {log}")
    print(f"PASS: VisionFive2 build on QEMU virt; log: {log}")


if __name__ == "__main__":
    main()
