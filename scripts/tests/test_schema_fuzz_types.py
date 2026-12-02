"""schema-fuzz's list of types to fuzz (dgtlrift/cddlc#296): an app that
can't list its types is a `start` finding and is left out, and a run with no
type to fuzz is a `no-types` finding, never a pass of 0 values."""

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("schema_fuzz", SCRIPTS / "schema-fuzz.py")
sf = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(sf)


def app(script):
    """A stand-in reference app: `types` runs this shell script."""
    return (["sh", "-c", script, "app"], None)


class ListTypes(unittest.TestCase):
    def setUp(self):
        self.findings = []

    def finding(self, cls, **kw):
        self.findings.append({"class": cls, **kw})

    def classes(self):
        return [f["class"] for f in self.findings]

    def test_the_types_every_app_lists(self):
        apps = {"cpp": app("echo a b c"), "python": app("echo b c d")}
        self.assertEqual(sf.list_types(apps, [], self.finding), ["b", "c"])
        self.assertEqual(self.findings, [])

    def test_an_app_that_fails_is_a_start_finding_and_left_out(self):
        apps = {"cpp": app("echo a b"),
                "python": app("echo 'ImportError: no module named re' >&2; exit 1")}
        self.assertEqual(sf.list_types(apps, [], self.finding), ["a", "b"])
        self.assertEqual(self.classes(), ["start"])
        f = self.findings[0]
        self.assertEqual(f["language"], "python")
        self.assertIn("exit code 1", f["message"])
        self.assertIn("ImportError", f["message"])
        self.assertTrue(f["replay"].endswith(" types"))
        self.assertEqual(list(apps), ["cpp"])

    def test_an_app_that_lists_nothing_is_a_start_finding(self):
        apps = {"csharp": app("true")}
        self.assertEqual(sf.list_types(apps, [], self.finding), [])
        self.assertEqual(self.classes(), ["start"])
        self.assertIn("listed no types", self.findings[0]["message"])
        self.assertEqual(apps, {})

    def test_no_type_in_common_is_a_no_types_finding(self):
        apps = {"cpp": app("echo a"), "python": app("echo b")}
        self.assertEqual(sf.list_types(apps, [], self.finding), [])
        self.assertEqual(self.classes(), ["no-types"])

    def test_types_not_in_the_schema_is_a_no_types_finding(self):
        apps = {"cpp": app("echo a b")}
        self.assertEqual(sf.list_types(apps, ["zzz"], self.finding), [])
        self.assertEqual(self.classes(), ["no-types"])
        self.assertIn("zzz", self.findings[0]["message"])

    def test_types_picks_from_those_listed(self):
        apps = {"cpp": app("echo a b c")}
        self.assertEqual(sf.list_types(apps, ["c", "a", "x"], self.finding), ["a", "c"])
        self.assertEqual(self.findings, [])

    def test_every_class_has_a_likely_fault(self):
        for cls in ("start", "no-types"):
            self.assertIn(cls, sf.LIKELY)


if __name__ == "__main__":
    unittest.main()
