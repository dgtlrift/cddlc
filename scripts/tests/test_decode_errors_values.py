"""decode-errors' --values breakages (dgtlrift/cddlc#342): each leaf gets
other values of its own type, inside arrays, maps and tags, and a leaf already
holding one of them isn't given it again."""

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("decode_errors", SCRIPTS / "decode-errors.py")
de = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(de)


class ValueBreakages(unittest.TestCase):
    def test_a_leaf_gets_other_values_of_its_type(self):
        got = [b for _, b in de.value_breakages(("uint", 5))]
        self.assertEqual(got, [("uint", 0), ("uint", 10**12)])

    def test_a_value_it_already_has_is_left_out(self):
        got = [b for _, b in de.value_breakages(("text", ""))]
        self.assertEqual(got, [("text", "x" * 70)])

    def test_containers_keep_their_shape(self):
        tree = ("map", [(("text", "a"), ("array", [("bytes", b"\x01")])),
                        (("text", "t"), ("tag", 1, ("nint", 3)))])
        got = list(de.value_breakages(tree))
        # A description shows the value's first 12 characters.
        self.assertEqual([d for d, _ in got], ["a/0: bytes b''", "a/0: bytes b'\\xff\\xff\\x",
                                               "t: nint 0", "t: nint 100000000000"])
        self.assertEqual(got[0][1], ("map", [(("text", "a"), ("array", [("bytes", b"")])),
                                             (("text", "t"), ("tag", 1, ("nint", 3)))]))
        self.assertEqual(got[2][1], ("map", [(("text", "a"), ("array", [("bytes", b"\x01")])),
                                             (("text", "t"), ("tag", 1, ("nint", 0)))]))

    def test_other_kinds_get_none(self):
        self.assertEqual(list(de.value_breakages(("raw", b"\xf5"))), [])


if __name__ == "__main__":
    unittest.main()
