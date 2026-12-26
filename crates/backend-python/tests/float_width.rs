//! A `float64` / `float` is written at 8 bytes, as C++ and C# write it: cbor2
//! shortens +-inf and NaN to a half, so `_f64` writes those itself, with
//! `--dcbor` too (dgtlrift/cddlc#506).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn source(dcbor: bool) -> String {
    let parsed = parse_cddl(
        "r = { a: float64, b: float, d: float32 }",
        PathBuf::from("f.cddl"),
    )
    .expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        dcbor,
        ..CodegenOptions::default()
    };
    let out = PythonBackend.generate(&m, &opts).expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn float64_keeps_its_width() {
    let py = source(false);
    assert!(py.contains("def _f64(v: float) -> Any:"), "{py}");
    assert!(py.contains("m[\"a\"] = _f64(self.a)"), "{py}");
    assert!(py.contains("m[\"b\"] = _f64(self.b)"), "{py}");
    assert!(py.contains("m[\"d\"] = _f32(self.d)"), "{py}");
}

/// With `--dcbor` too: a float64 member takes no shorter float, which cbor2
/// writes for infinity and NaN (dgtlrift/cddlc#506).
#[test]
fn dcbor_keeps_the_width() {
    let py = source(true);
    assert!(py.contains("m[\"a\"] = _f64(self.a)"), "{py}");
}
