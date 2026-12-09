//! A float16 member (`#7.25`) is written in 2 bytes, as the other backends
//! write it (dgtlrift/cddlc#347); a float32 in 4 and a float64 in 8.

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn each_float_width_is_written_as_declared() {
    let src = "r = { h: #7.25, s: float32, d: float64 }";
    let parsed = parse_cddl(src, PathBuf::from("fw.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let s = DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("lib/fw.dart"))
        .expect("the library")
        .content;
    assert!(
        s.contains("CborString('h'): (CborFloat(h)..halfPrecision()),"),
        "{s}"
    );
    assert!(
        s.contains("CborString('s'): (CborFloat((Float32List(1)..[0] = s)[0])..floatPrecision()),"),
        "{s}"
    );
    assert!(
        s.contains("CborString('d'): (CborFloat(d)..doublePrecision()),"),
        "{s}"
    );
}
