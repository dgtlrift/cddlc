"""A language's variants in the refapp scripts (dgtlrift/cddlc#341): `java-ee`
is Java generated with `--java-flavor ee`, in its own work folder, with Java's
toolchain check and application."""

import importlib.util
import sys
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent.parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("refapp_matrix", SCRIPTS / "refapp-matrix.py")
rm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rm)


class Variants(unittest.TestCase):
    def test_base_lang(self):
        self.assertEqual(rm.base_lang("java-ee"), "java")
        self.assertEqual(rm.base_lang("java"), "java")
        self.assertEqual(rm.base_lang("dart"), "dart")

    def test_java_ee_is_generated_as_java_with_the_ee_flavor(self):
        calls = []

        def fake_run(cmd, **kw):
            calls.append(cmd)
            # Stop after generating: the build isn't what's under test.
            return mock.Mock(returncode=1, stderr="stop", stdout="")

        with mock.patch.object(rm, "run", fake_run):
            with self.assertRaises(SystemExit) as e:
                rm.build("java-ee", Path("/s/iot.cddl"), Path("/w"), "cddlc", "python3")
        # The paths as this OS writes them (`\\s\\iot.cddl` on Windows).
        self.assertEqual(calls[0], ["cddlc", "generate", str(Path("/s/iot.cddl")), "-l", "java", "--interop",
                                    "--interop-langs", "java", "-o", str(Path("/w/java-ee")),
                                    "--java-flavor", "ee"])
        self.assertIn("java-ee: generate failed", str(e.exception))

    def test_the_defaults_include_java_ee(self):
        for script in ("refapp-matrix.py", "decode-errors.py", "schema-fuzz.py"):
            self.assertIn(",java,java-ee,", (SCRIPTS / script).read_text(), script)


if __name__ == "__main__":
    unittest.main()
