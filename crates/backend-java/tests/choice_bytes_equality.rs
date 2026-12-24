//! A record whose member may hold a `byte[]` (`payload: bstr / nil`, held as
//! an `Object`) compares it by content, not identity (COSE, dgtlrift/cddlc#445).

use std::path::PathBuf;

use backend_java::JavaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = JavaBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_bytes_or_nil_member_compares_by_content() {
    let g = generate("msg = [p: bstr / nil, n: uint]\n");
    assert!(g.contains("Cddl.eq(this.p, that.p)"), "{g}");
}

#[test]
fn an_any_member_compares_by_content() {
    let g = generate("msg = [p: any, n: uint]\n");
    assert!(g.contains("Cddl.eq(this.p, that.p)"), "{g}");
}
