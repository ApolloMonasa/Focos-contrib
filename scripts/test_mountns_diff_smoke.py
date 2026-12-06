"""验证 MountNamespace 差分测试与静态 runner 双顺序输出的解析逻辑。"""
import unittest

from mountns_diff_smoke import parse_cases, verify_runner_dual_order_output


class MountnsDiffSmokeTest(unittest.TestCase):
    def test_parse_preserves_order_and_accepts_crlf(self):
        self.assertEqual(
            list(
                parse_cases(
                    "booting\r\nCASE fork_shares_mount_ns = 1\r\nCASE stat_bin_bash_enoent = -2\nMOUNTNS_DIFF_DONE\n"
                ).items()
            ),
            [("fork_shares_mount_ns", 1), ("stat_bin_bash_enoent", -2)],
        )

    def test_reject_incomplete_or_malformed_cases(self):
        for output in (
            "CASE fork_shares_mount_ns = 1\n",
            "CASE dup = 0\nCASE dup = 0\nMOUNTNS_DIFF_DONE\n",
            "CASE bad = 01\nMOUNTNS_DIFF_DONE\n",
            "CASE bad = -0\nMOUNTNS_DIFF_DONE\n",
            "MOUNTNS_DIFF_DONE\nCASE late = 0\n",
            "MOUNTNS_DIFF_DONE\nMOUNTNS_DIFF_DONE\n",
            "MOUNTNS_DIFF_FAILED\nMOUNTNS_DIFF_DONE\n",
        ):
            with self.subTest(output=output), self.assertRaises(ValueError):
                parse_cases(output)

    def test_verify_runner_dual_order_checks_sequence_and_interp(self):
        good = "\n".join(
            [
                "#### OS COMP TEST GROUP START libcbench-glibc ####",
                "PT_INTERP_ACTIVE",
                "DYN_PAYLOAD_OK:glibc-lp64d",
                "#### OS COMP TEST GROUP END libcbench-glibc ####",
                "#### OS COMP TEST GROUP START libcbench-musl ####",
                "PT_INTERP_ACTIVE",
                "DYN_PAYLOAD_OK:musl-lp64d",
                "PT_INTERP_ACTIVE",
                "DYN_PAYLOAD_OK:musl-sf",
                "#### OS COMP TEST GROUP END libcbench-musl ####",
                "FocOS groups summary: ran=4 ok=4 failed=0",
            ]
        )
        verify_runner_dual_order_output(good, "glibc,musl")
        with self.assertRaisesRegex(ValueError, "order mismatch"):
            verify_runner_dual_order_output(good, "musl,glibc")
        with self.assertRaisesRegex(ValueError, "PT_INTERP"):
            verify_runner_dual_order_output(good.replace("PT_INTERP_ACTIVE\n", "", 1), "glibc,musl")


if __name__ == "__main__":
    unittest.main()
