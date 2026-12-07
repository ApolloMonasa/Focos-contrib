"""Reject incomplete, malformed or reordered differential evidence."""
import unittest

from creds_dac_diff_smoke import DONE, parse_cases


class CredsDacDiffSmokeTest(unittest.TestCase):
    def test_parse_preserves_case_order_and_normalizes_crlf(self):
        result = parse_cases(
            f"boot\r\nCASE deny = -1\r\nCASE allow = 0\n{DONE}\n", ("deny", "allow")
        )
        self.assertEqual(list(result.items()), [("deny", -1), ("allow", 0)])

    def test_reject_reordered_missing_or_extra_cases(self):
        for lines in (
            "CASE allow = 0\nCASE deny = -1",
            "CASE deny = -1",
            "CASE deny = -1\nCASE allow = 0\nCASE extra = 0",
        ):
            with self.subTest(lines=lines), self.assertRaises(ValueError):
                parse_cases(f"{lines}\n{DONE}\n", ("deny", "allow"))

    def test_reject_malformed_or_ambiguous_output(self):
        for output in (
            "CASE test = 0\n",
            f"CASE test = bad\n{DONE}\n",
            f"CASE test = 00\n{DONE}\n",
            f"CASE test = -0\n{DONE}\n",
            f"CASE test = 0\nCASE test = 0\n{DONE}\n",
            f"{DONE}\nCASE test = 0\n",
            f"CASE test = 0\n{DONE}\n{DONE}\n",
            f"CASE test = 0\nCREDS_DAC_DIFF_FAILED\n{DONE}\n",
        ):
            with self.subTest(output=output), self.assertRaises(ValueError):
                parse_cases(output, ("test",))
