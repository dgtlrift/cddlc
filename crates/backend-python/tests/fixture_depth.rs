//! Where a test value's nesting stops, an array or table is empty, not
//! null, as a required one must be there (dgtlrift/cddlc#245).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = PythonBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const NODE: &str = "node = { name: tstr, kids: [* node], ? attrs: { * tstr => node } }";

#[test]
fn a_nested_value_ends_with_empty_arrays_and_tables() {
    let g = generate(NODE);
    assert!(!g.contains(NULL_ENTRY), "{g}");
    assert!(g.contains(EMPTY_TABLE), "{g}");
}

const NULL_ENTRY: &str = "{\"hello\": None}";
const EMPTY_TABLE: &str = "attrs=NodeAttrs()";

/// A type that does not hold itself is built in full past the depth where
/// the nesting stops: a required member is there (COSE's `header_map`, deep
/// in a tagged message, dgtlrift/cddlc#445).
const DEEP: &str = "top = [a: l1, n: uint]\nl1 = [b: l2, n: uint]\nl2 = [c: l3, n: uint]\nl3 = [d: l4, n: uint]\nl4 = [e: l5, n: uint]\nl5 = [f: l6, n: uint]\nl6 = [g: leaf, n: uint]\nleaf = { 5 => bstr // 6 => bstr }\n";

#[test]
fn a_deep_value_that_cannot_recur_is_built_in_full() {
    let g = generate(DEEP);
    assert!(g.contains("f=L6(g=Leaf.make_Alt1(LeafAlt1(field_5="), "{g}");
}

/// An alias doesn't nest: past the depth where the nesting stops it's its
/// type's value, not None (RFC 8990's `IPPROTO_TCP = 6`, dgtlrift/cddlc#438).
#[test]
fn a_deep_alias_is_its_value() {
    let g = generate(
        "top = [a: l1, n: uint]\nl1 = [a: l2, n: uint]\nl2 = [a: l3, n: uint]\nl3 = [a: l4, n: uint]\nl4 = [a: l5, n: uint]\nl5 = [a: l6, n: uint]\nl6 = [p: proto, n: uint]\nproto = tcp / udp\ntcp = 6\nudp = 17\n",
    );
    assert!(!g.contains("Proto.make_Tcp(None)"), "{g}");
    assert!(g.contains("Proto.make_Tcp(Tcp(value=6))"), "{g}");
}
