//! Where a test value's nesting stops, it decodes back to itself: required
//! slices, maps and byte strings are empty, not nil (dgtlrift/cddlc#226).

use std::path::PathBuf;

use backend_go::GoBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// The generated tests.
fn tests(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = GoBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate");
    out.files[2].content.clone()
}

#[test]
fn a_nested_value_ends_with_empty_slices_not_nil() {
    let t = tests("node = { name: tstr, kids: [* node], ? attrs: { * tstr => node } }");
    // The innermost Node has its kids, an empty slice, and no attrs.
    assert!(t.contains("Node{Kids: NodeKids{}}"), "{t}");
    assert!(!t.contains("Node{}"), "{t}");
}

#[test]
fn a_nested_struct_fills_its_own_slices() {
    let t = tests("a = { b: b, ? next: a }\nb = { items: [* uint], raw: bstr }");
    // The innermost A holds a B whose slice and bytes are empty, not nil.
    assert!(t.contains("A{B: B{Items: BItems{}, Raw: []byte{}}}"), "{t}");
    assert!(!t.contains("A{}"), "{t}");
}

/// A type that doesn't hold itself is built in full past the depth where the
/// nesting stops, its literal members too (RFC 9171's `eid`, deep in RFC
/// 9173's blocks, dgtlrift/cddlc#441).
#[test]
fn a_deep_value_that_cannot_recur_is_built_in_full() {
    let t = tests(
        "top = [a: l1, n: uint]\nl1 = [a: l2, n: uint]\nl2 = [a: l3, n: uint]\nl3 = [a: l4, n: uint]\nl4 = [a: l5, n: uint]\nl5 = [a: l6, n: uint]\nl6 = [a: l7, n: uint]\nl7 = [a: l8, n: uint]\nl8 = [a: l9, n: uint]\nl9 = [a: l10, n: uint]\nl10 = [g: leaf, n: uint]\nleaf = [code: 1, x: uint] / [code: 2, y: tstr]\n",
    );
    assert!(!t.contains("LeafAlt0{}"), "{t}");
    assert!(
        t.contains("L9{A: L10{G: NewLeafVariant0(LeafAlt0{Code: uint64(1), X: uint64(42)})"),
        "{t}"
    );
}
