"""验证启动标记、失败诊断和内核路径边界。"""
from pathlib import Path
import re
import unittest

import smoke


class SmokeValidationTests(unittest.TestCase):
    def test_accepts_clean_boot_output(self):
        smoke.validate_result("FocOS: early S-mode boot\nFOCOS_BOOT_OK\n", 0)

    def test_rejects_nonzero_exit(self):
        with self.assertRaises(ValueError):
            smoke.validate_result("FOCOS_BOOT_OK\n", 1)

    def test_rejects_panic_output(self):
        with self.assertRaises(ValueError):
            smoke.validate_result("FOCOS_PANIC\nFOCOS_BOOT_OK\n", 0)

    def test_rejects_missing_or_duplicate_marker(self):
        with self.assertRaises(ValueError):
            smoke.validate_result("FocOS: early S-mode boot\n", 0)
        with self.assertRaises(ValueError):
            smoke.validate_result("FOCOS_BOOT_OK\nFOCOS_BOOT_OK\n", 0)


class KernelBootBoundaryTests(unittest.TestCase):
    def test_kernel_has_no_contest_path_aliases(self):
        kernel = Path(__file__).resolve().parents[1] / "kernel"
        forbidden = re.compile(r"/musl|/glibc|testcode\.sh|run-all\.sh|/proc/passwd|/proc/group")
        for path in kernel.rglob("*.rs"):
            with self.subTest(path=path.relative_to(kernel)):
                self.assertNotRegex(path.read_text(encoding="utf-8"), forbidden)


if __name__ == "__main__":
    unittest.main()
