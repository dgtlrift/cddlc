//! A test value has the items a repeated member needs, in a nested record
//! too (dgtlrift/cddlc#438).

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    CppBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A record that needs an item, in another record (RFC 8990's
/// `divert-option` in `response-message`, dgtlrift/cddlc#438).
const NESTED: &str = "outer = [a: inner, n: uint]\ninner = [tag: 1, +item: opt]\nopt = [k: 1, v: tstr] / [k: 2, v: uint]\n";

#[test]
fn a_nested_record_has_the_items_it_needs() {
    let g = generate(NESTED, Format::Cbor);
    assert!(
        g.contains("original.a = [] { Inner v{}; v.item_count = 1; return v; }();"),
        "{g}"
    );
    let g = generate(NESTED, Format::Json);
    assert!(
        g.contains("original.a = [] { Inner v{}; v.item.resize(1); return v; }();"),
        "{g}"
    );
}
