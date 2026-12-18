"""Exercise packaging with a compact synthetic two-segment ELF."""

import unittest

from pack_riscv_image import ELF_HEADER, IMAGE_HEADER, KERNEL_BASE, PROGRAM_HEADER, flat_image

VF2_OFFSET = 0x4020_0000


def make_elf(*, code0=0x0400_006F, magic2=0x05435352, text_offset=VF2_OFFSET,
             second_address=KERNEL_BASE + 0x100):
    header = IMAGE_HEADER.pack(code0, 0, text_offset, 4096, 0, 2, 0, 0,
                               b"RISCV\x00\x00\x00", magic2, 0)
    ident = b"\x7fELF\x02\x01\x01".ljust(16, b"\x00")
    elf = ELF_HEADER.pack(ident, 2, 243, 1, KERNEL_BASE, 64, 0, 0, 64, 56, 2, 0, 0, 0)
    offset = len(elf) + 2 * PROGRAM_HEADER.size
    first = PROGRAM_HEADER.pack(1, 5, offset, KERNEL_BASE, KERNEL_BASE, 64, 64, 4)
    second = PROGRAM_HEADER.pack(1, 6, offset + 64, second_address, second_address, 4, 128, 4)
    return elf + first + second + header + b"data"


class PackImageTests(unittest.TestCase):
    def test_loads_and_zero_fills_address_gap(self):
        image = flat_image(make_elf(), VF2_OFFSET)
        self.assertEqual(len(image), 0x104)
        self.assertEqual(image[0x30:0x38], b"RISCV\x00\x00\x00")
        self.assertEqual(image[64:0x100], bytes(0x100 - 64))
        self.assertEqual(image[0x100:], b"data")

    def test_rejects_bad_magic2(self):
        with self.assertRaisesRegex(ValueError, "magic2"):
            flat_image(make_elf(magic2=0), VF2_OFFSET)

    def test_rejects_wrong_entry_jump(self):
        with self.assertRaisesRegex(ValueError, "invalid RISC-V Image entry jump"):
            flat_image(make_elf(code0=0x0440_006F), VF2_OFFSET)

    def test_rejects_bad_text_offset(self):
        with self.assertRaisesRegex(ValueError, "text_offset"):
            flat_image(make_elf(text_offset=0x20_0000), VF2_OFFSET)

    def test_rejects_overlapping_segments(self):
        with self.assertRaisesRegex(ValueError, "overlapping"):
            flat_image(make_elf(second_address=KERNEL_BASE + 32), VF2_OFFSET)
