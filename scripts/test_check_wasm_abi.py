"""Unit tests for scripts/check-wasm-abi.py (run: python3 -m unittest discover scripts)."""
import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

_spec = importlib.util.spec_from_file_location(
    "check_wasm_abi", Path(__file__).with_name("check-wasm-abi.py")
)
abi = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = abi  # dataclasses resolves the module by name
_spec.loader.exec_module(abi)

SRC = """
const SVC_A: i32 = 7;
const MID_X: i32 = 1;
const MID_Y: i32 = 2;
fn f() {
    self.invoke(SVC_A, MID_X, &[]);
    self.invoke(
        SVC_A,
        MID_Y,
        &req,
    );
}
"""


class CheckAbi(unittest.TestCase):
    def test_collects_single_and_multiline_pairs(self):
        pairs = abi.collect_pairs("x.rs", SRC)
        self.assertEqual(sorted((p.svc, p.mid) for p in pairs), [(7, 1), (7, 2)])

    def test_reports_only_pairs_missing_from_exports(self):
        pairs = abi.collect_pairs("x.rs", SRC)
        missing = abi.find_missing(pairs, {(7, 1)})
        self.assertEqual([(p.svc, p.mid) for p in missing], [(7, 2)])

    def test_unresolvable_names_are_skipped_not_flagged(self):
        pairs = abi.collect_pairs("x.rs", "fn g() { call(SVC_B, MID_Z); }")
        self.assertEqual(pairs, [])

    def test_exports_parsed_from_skeleton_text(self):
        skel = '(export "w_3_4" (func 9))\n(export "wasm_alloc" (func 1))\n'
        self.assertEqual(abi.parse_exports(skel), {(3, 4)})

    def test_main_exit_codes(self):
        with tempfile.TemporaryDirectory() as d:
            src = Path(d, "src")
            src.mkdir()
            (src / "x.rs").write_text(SRC)
            exports = Path(d, "exports.txt")
            exports.write_text('(export "w_7_1" (func 1))\n(export "w_7_2" (func 2))\n')
            self.assertEqual(abi.main(["--src", str(src), "--exports", str(exports)]), 0)
            exports.write_text('(export "w_7_1" (func 1))\n')
            self.assertEqual(abi.main(["--src", str(src), "--exports", str(exports)]), 1)

    def test_empty_export_set_is_an_error_not_a_pass(self):
        with tempfile.TemporaryDirectory() as d:
            src = Path(d, "src")
            src.mkdir()
            (src / "x.rs").write_text(SRC)
            exports = Path(d, "exports.txt")
            exports.write_text("")
            self.assertEqual(abi.main(["--src", str(src), "--exports", str(exports)]), 2)


if __name__ == "__main__":
    unittest.main()
