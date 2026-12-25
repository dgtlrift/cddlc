//! A computed key of an inline choice takes a key no named member has: RFC
//! 9581's `* ((nint/text) .feature "etime-elective-extension") => any` took
//! `-1`, a member's key, and the test value broke the map (dgtlrift/cddlc#435).

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("ck.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    NodeJsBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// `.feature` keeps the key an inline choice.
const ONE: &str = "m = { 1: int, ? -1: uint, * ((int/tstr) .feature \"x\") => any }\n";

#[test]
fn an_inline_choice_key_is_one_no_member_has() {
    let g = generate(ONE);
    let key = r#"extra: new Map([['other-key', "#;
    assert!(g.contains(key), "no {key:?} in:\n{g}");
}
