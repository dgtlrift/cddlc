//! A float32 or float64 member keeps its width for infinity and NaN: the CBOR
//! library's defaults write both as float16, which `#7.26` or `#7.27` doesn't
//! match (dgtlrift/cddlc#504).

use std::path::PathBuf;

use backend_go::GoBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn infinity_and_nan_keep_their_width() {
    let parsed = parse_cddl("r = [* float32]", PathBuf::from("fw.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = GoBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate");
    let src = out
        .files
        .iter()
        .find(|f| f.path.ends_with(".go") && !f.path.ends_with("_test.go"))
        .unwrap()
        .content
        .clone();
    assert!(src.contains("InfConvert:    cbor.InfConvertNone,"), "{src}");
    assert!(src.contains("NaNConvert:    cbor.NaNConvertNone,"), "{src}");
}
