"""scripts/interop-matrix.py (dgtlrift/cddlc#166, #218): the platform label,
the verdicts, the report's cells, and checking that imported encodings are of
the same instances."""

import importlib.util
import sys
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent.parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("interop_matrix", SCRIPTS / "interop-matrix.py")
mx = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mx)


class Label(unittest.TestCase):
    def test_os_and_arch_as_test_all_names_them(self):
        for system, machine, want in [("Linux", "x86_64", "linux-x86_64"), ("Darwin", "arm64", "macos-arm64"),
                                      ("Windows", "AMD64", "windows-x86_64"), ("Linux", "aarch64", "linux-arm64")]:
            with mock.patch.object(mx._platform, "system", return_value=system), \
                    mock.patch.object(mx._platform, "machine", return_value=machine):
                self.assertEqual(mx.platform_label(), want)


class Verdict(unittest.TestCase):
    def test_errors_are_the_reports_outcome(self):
        for outcome in ("decode-error", "constraint-violation", "crash"):
            v, detail, err = mx.verdict({"outcome": outcome, "error": {"message": "m", "path": "$.a", "offset": 3}}, b"\x01")
            self.assertEqual((v, detail), (outcome, "m"))
            self.assertEqual(err, {"message": "m", "path": "$.a", "offset": 3})

    def test_same_bytes_are_ok(self):
        self.assertEqual(mx.verdict({"outcome": "ok", "output": "01"}, b"\x01")[0], "ok")


class Markdown(unittest.TestCase):
    def test_cells_rows_and_failures(self):
        inst = {"schema": "s/x.cddl", "seed": 1, "count": 2, "cddlc": "v1", "sha256": "ab" * 32}
        names = ["a@p", "b@p", "a@q"]
        cells = {"a@p": {"b@p": {"ok": 3}}, "b@p": {"a@p": {"ok": 2, "equal-except-encoding": 1}},
                 "a@q": {"a@p": {"ok": 2, "decode-error": 1}, "b@p": {"skipped": 3}}}
        encode = {"a@p": {"ok": 3}, "b@p": {"ok": 3}}
        neg = {"a@p": {"rejected": 4, "accepted": []}, "b@p": {"rejected": 3, "accepted": [{}]}}
        fail = [{"encoder": "a@q", "decoder": "a@p", "type": "t", "seed": 2, "verdict": "decode-error",
                 "detail": "bad", "error": {"path": "$.x", "offset": 1}, "input": "a1"}]
        md = mx.markdown(inst, "p", names, cells, encode, neg, fail, "")
        self.assertIn("| encoder ↓ decoder → | a@p | b@p |", md)
        self.assertIn("| a@p |  | ok 3 |", md)
        self.assertIn("| b@p | ok 3 (≈1) |  |", md)
        self.assertIn("| a@q | **1 FAIL** | skipped 3 |", md)
        self.assertIn("| **rejects the invalid** | ok 4 | **1 taken** |", md)
        self.assertIn('a@q → a@p: `t` seed 2: **decode-error**: bad; path "$.x", offset 1', md)


if __name__ == "__main__":
    unittest.main()
