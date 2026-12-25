//! A type that doesn't hold itself is built in full past the depth where a
//! test value's nesting stops: a required member is there (COSE's
//! `header_map`, deep in a tagged message, dgtlrift/cddlc#445).

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = NodeJsBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A type that does not hold itself is built in full past the depth where
/// the nesting stops: a required member is there (COSE's `header_map`, deep
/// in a tagged message, dgtlrift/cddlc#445).
const DEEP: &str = "top = [a: l1, n: uint]\nl1 = [b: l2, n: uint]\nl2 = [c: l3, n: uint]\nl3 = [d: l4, n: uint]\nl4 = [e: l5, n: uint]\nl5 = [f: l6, n: uint]\nl6 = [g: leaf, n: uint]\nleaf = { 5 => bstr // 6 => bstr }\n";

#[test]
fn a_deep_value_that_cannot_recur_is_built_in_full() {
    let g = generate(DEEP);
    assert!(
        g.contains("f: { g: { kind: \"Alt1\", value: { field_5: new Uint8Array() } } as Leaf"),
        "{g}"
    );
}

/// Where the nesting stops, a required table is an empty `Map`, not `{}`,
/// which isn't iterable (RFC 8927's `properties: { + tstr => schema }`,
/// dgtlrift/cddlc#442).
#[test]
fn a_nested_table_ends_empty() {
    let g = generate(
        "top = [a: l1, n: uint]\nl1 = [a: l2, n: uint]\nl2 = [a: l3, n: uint]\nl3 = [a: l4, n: uint]\nl4 = [a: l5, n: uint]\nl5 = [a: l6, n: uint]\nl6 = { m: { * tstr => node } }\nnode = { kids: { + tstr => node } } / { leaf: uint }\n",
    );
    assert!(g.contains("{ kids: new Map() } as NodeAlt0"), "{g}");
    assert!(!g.contains("{} as NodeAlt0Kids"), "{g}");
}
