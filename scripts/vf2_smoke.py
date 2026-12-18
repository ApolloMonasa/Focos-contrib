#!/usr/bin/env python3
"""Boot the visionfive2 ELF on QEMU virt and verify the separate U-Boot Image."""

import asyncio
import hashlib
import re
import shlex
import subprocess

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
