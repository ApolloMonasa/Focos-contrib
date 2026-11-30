"""验证精简后的 smoke.py 标记、panic 与退出状态检查逻辑。"""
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


if __name__ == "__main__":
    unittest.main()
