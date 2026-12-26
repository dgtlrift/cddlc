//! A float is written at the width its CDDL gives it, as the other languages
//! write it, not in nanocbor's shortest form, with `--dcbor` too.

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(dcbor: bool) -> String {
    let src = "reading = { value: float32, total: float64, half: float16 }";
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        dcbor,
        ..CodegenOptions::default()
    };
    let out = CppBackend.generate(&m, &opts).expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn floats_keep_their_width() {
    let all = generate(false);
    assert!(all.contains("inline int cddlc_fmt_float32("), "{all}");
    assert!(all.contains("cddlc_fmt_float32(enc, "), "{all}");
    assert!(all.contains("cddlc_fmt_float64(enc, "), "{all}");
    // A float16 is a half when exact, as nanocbor writes it.
    assert!(all.contains("nanocbor_fmt_float(enc, "), "{all}");
}

/// With `--dcbor` too: a float64 member takes no shorter float
/// (dgtlrift/cddlc#506).
#[test]
fn dcbor_floats_keep_their_width() {
    let all = generate(true);
    assert!(all.contains("cddlc_fmt_float32(enc, "), "{all}");
    assert!(!all.contains("nanocbor_fmt_double(enc, "), "{all}");
}
