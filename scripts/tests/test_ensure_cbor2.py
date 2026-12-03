"""The scripts' cbor2 check: without cbor2 >= 6 in the Python that runs them,
they run again under --python, else CDDLC_PYTHON, the first that has it. They
used to try only CDDLC_PYTHON, so a run with --python and no CDDLC_PYTHON
stopped before it started."""

import importlib.util
import os
import sys
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent.parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("refapp_matrix", SCRIPTS / "refapp-matrix.py")
rm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rm)


class Switched(Exception):
    """os.execv, stopped: the Python it would have run."""


def execv(path, argv):
    raise Switched(argv[0])


class EnsureCbor2(unittest.TestCase):
    def run_check(self, python, env, has_cbor2):
        """The Python ensure_cbor2 switches to, or None if it gives up."""
        ok = mock.Mock(returncode=0)
        bad = mock.Mock(returncode=1)
        environ = {k: v for k, v in os.environ.items()
                   if k not in ("CDDLC_PYTHON", "CDDLC_SCRIPT_SWITCHED")}
        environ.update(env)
        with mock.patch.object(rm, "cbor2", None), \
                mock.patch.dict(os.environ, environ, clear=True), \
                mock.patch.object(rm.shutil, "which", side_effect=lambda p: p), \
                mock.patch.object(rm.subprocess, "run",
                                  side_effect=lambda cmd, **kw: ok if cmd[0] in has_cbor2 else bad), \
                mock.patch.object(rm.os, "execv", side_effect=execv), \
                mock.patch("sys.stderr"):
            try:
                rm.ensure_cbor2(["script.py"], python)
            except Switched as s:
                return s.args[0]
            except SystemExit:
                return None
        self.fail("ensure_cbor2 neither switched nor exited")

    def test_its_python_flag_is_tried(self):
        self.assertEqual(self.run_check("/venv/python", {}, {"/venv/python"}), "/venv/python")

    def test_its_python_flag_comes_before_the_environment(self):
        self.assertEqual(
            self.run_check("/venv/python", {"CDDLC_PYTHON": "/env/python"},
                           {"/venv/python", "/env/python"}),
            "/venv/python")

    def test_the_environment_when_the_flag_has_no_cbor2(self):
        self.assertEqual(
            self.run_check("/bare/python", {"CDDLC_PYTHON": "/env/python"}, {"/env/python"}),
            "/env/python")

    def test_neither_has_it(self):
        self.assertIsNone(self.run_check("/bare/python", {}, set()))


if __name__ == "__main__":
    unittest.main()
