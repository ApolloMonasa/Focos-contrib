#!/usr/bin/env python3
"""Package a RISC-V kernel ELF as a flat Linux Image for U-Boot booti."""

import argparse
import hashlib
from pathlib import Path
import struct

KERNEL_BASE = 0x8020_0000
ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
IMAGE_HEADER = struct.Struct("<IIQQQIIQ8sII")


def flat_image(elf, expected_text_offset):
    """Return file-backed LOAD bytes with address gaps zero-filled."""
    if len(elf) < ELF_HEADER.size:
        raise ValueError("truncated ELF header")
    ident, _, machine, _, entry, phoff, _, _, _, phsize, phnum, *_ = ELF_HEADER.unpack_from(elf)
    if ident[:7] != b"\x7fELF\x02\x01\x01" or machine != 243:
        raise ValueError("expected little-endian RISC-V ELF64")
    if (entry != KERNEL_BASE or phnum == 0 or phsize != PROGRAM_HEADER.size
            or phoff < ELF_HEADER.size or phoff + phsize * phnum > len(elf)):
        raise ValueError("invalid kernel entry or program header table")

    loads = []
    for index in range(phnum):
        kind, _, offset, _, address, filesz, memsz, _ = PROGRAM_HEADER.unpack_from(elf, phoff + index * phsize)
        if kind != 1:
            raise ValueError(f"unexpected program header type {kind}")
        if (address < KERNEL_BASE or not memsz or filesz > memsz
                or offset + filesz > len(elf) or address + memsz >= 1 << 64):
            raise ValueError(f"invalid PT_LOAD segment {index}")
        loads.append((address, offset, filesz, memsz))
    loads.sort()
    base, offset, filesz, _ = loads[0]
    if base != KERNEL_BASE or filesz < IMAGE_HEADER.size:
        raise ValueError("missing Image header at kernel base")
    prev_end = base
    for address, _, _, memsz in loads:
        if address < prev_end:
            raise ValueError("overlapping PT_LOAD segments")
        prev_end = address + memsz

    file_size = max(address - base + filesz for address, _, filesz, _ in loads if filesz)
    code0, _, text_offset, image_size, _, version, _, _, magic, magic2, _ = IMAGE_HEADER.unpack_from(elf, offset)
    if code0 != 0x0400_006F:  # jal x0, 64 jumps past the Image header.
        raise ValueError("invalid RISC-V Image entry jump")
    if magic != b"RISCV\x00\x00\x00" or magic2 != 0x05435352:
        raise ValueError("invalid RISC-V Image magic or magic2")
    if version != 2 or text_offset != expected_text_offset:
        raise ValueError(f"unexpected Image version {version} or text_offset {text_offset:#x}")
    if image_size < max(file_size, prev_end - base) or image_size % 4096:
        raise ValueError("invalid Image size")

    image = bytearray(file_size)
    for address, offset, filesz, _ in loads:
        if filesz:
            start = address - base
            image[start:start + filesz] = elf[offset:offset + filesz]
    return bytes(image)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--elf", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--expected-text-offset", type=lambda value: int(value, 0), required=True)
    args = parser.parse_args()
    try:
        elf = args.elf.read_bytes()
        image = flat_image(elf, args.expected_text_offset)
        args.out.write_bytes(image)
        checksum_file = args.out.with_name(args.out.name + ".sha256")
        checksum_file.write_text(
            "".join(f"{hashlib.sha256(data).hexdigest()}  {path.name}\n"
                    for path, data in ((args.elf, elf), (args.out, image))),
            encoding="utf-8",
        )
    except (OSError, ValueError) as err:
        parser.exit(1, f"pack_riscv_image: {err}\n")
    print(f"Packed {args.out}: {len(image)} bytes, load={KERNEL_BASE:#x}, text_offset={args.expected_text_offset:#x}")


if __name__ == "__main__":
    main()
