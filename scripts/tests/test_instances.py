"""scripts/instances.py (dgtlrift/cddlc#165): the rules it takes from `cddlc
flatten`, and, with a built cddlc and cbor2, a stored set: valid instances
that validate, invalid ones that don't, the same from the same seeds."""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent.parent
ROOT = SCRIPTS.parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("instances", SCRIPTS / "instances.py")
inst = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(inst)

CDDLC = ROOT / "target" / "debug" / ("cddlc.exe" if os.name == "nt" else "cddlc")
SCHEMA = Path("crates/backend-buildtest/schemas/records.cddl")


def have_cbor2():
    try:
        import cbor2  # noqa: F401
        return True
    except ImportError:
        return False


class RuleNames(unittest.TestCase):
    def test_rules_in_order_without_generics_or_repeats(self):
        flat = "a = [x: int]\nb-c = a / tstr\nb-c //= bool\ng<T> = [T]\n  x: int,\n$sock /= uint\n"
        with mock.patch.object(inst, "run", return_value=mock.Mock(returncode=0, stdout=flat.encode(), stderr=b"")):
            self.assertEqual(inst.rule_names("cddlc", Path("s.cddl"), []), ["a", "b-c", "$sock"])


@unittest.skipUnless(CDDLC.is_file() and have_cbor2(), "needs a built cddlc and cbor2")
class StoredSet(unittest.TestCase):
    def make(self, out):
        subprocess.run([sys.executable, str(SCRIPTS / "instances.py"), str(SCHEMA), "--out", str(out),
                        "--types", "shape,point", "--count", "4", "--negatives", "3", "--cddlc", str(CDDLC),
                        "--python", sys.executable], cwd=ROOT, check=True, capture_output=True)
        return json.loads((out / "instances.json").read_text(encoding="utf-8"))

    def validates(self, kind, hexdata, work):
        p = work / "x.cbor"
        p.write_bytes(bytes.fromhex(hexdata))
        return subprocess.run([str(CDDLC), "validate", "--cddl", str(SCHEMA), "--type", kind, "--cbor", str(p)],
                              cwd=ROOT, capture_output=True).returncode == 0

    def test_valid_validate_invalid_dont_and_seeds_repeat(self):
        with tempfile.TemporaryDirectory() as t:
            t = Path(t)
            d = self.make(t / "a")
            self.assertEqual(d["format"], "cddlc-instances/1")
            self.assertEqual(d["schema"], SCHEMA.as_posix())
            self.assertEqual(sorted(d["types"]), ["point", "shape"])
            shape = d["types"]["shape"]
            self.assertIsNone(shape["valid"][0]["seed"])  # the minimal value first
            self.assertTrue(1 <= len(shape["invalid"]) <= 3)
            for kind, t_ in d["types"].items():
                for v in t_["valid"]:
                    self.assertTrue(self.validates(kind, v["cbor"], t), v)
                    self.assertTrue(v["diag"])
                for v in t_["invalid"]:
                    self.assertFalse(self.validates(kind, v["cbor"], t), v)
                    self.assertTrue(v["breaks"])
            self.assertEqual(d, self.make(t / "b"))


if __name__ == "__main__":
    unittest.main()
