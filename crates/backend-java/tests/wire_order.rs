//! A map with several computed members walks its other entries in wire order
//! (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_java::JavaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn java(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    JavaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn several_members_get_the_walk() {
    let out = java("m = { * nint => tstr, * uint => uint }");
    assert!(out.contains("List<OtherKey> otherOrder) {"), "{out}");
    assert!(
        out.contains("public record Other(String member, Object key, Object value) {"),
        "{out}"
    );
    assert!(
        out.contains("public record OtherKey(String member, Object key) {}"),
        "{out}"
    );
    assert!(out.contains("public List<Other> others() {"), "{out}");
    assert!(
        out.contains("order.add(new OtherKey(\"extra2\", k));"),
        "{out}"
    );
    // Built in code, without an order; and equality leaves the order out.
    assert!(out.contains("this(extra, extra2, List.of());"), "{out}");
    assert!(
        out.contains("return o instanceof M that && Cddl.eq(this.extra, that.extra) && Cddl.eq(this.extra2, that.extra2);"),
        "{out}"
    );
    assert!(
        out.contains("assertEquals(original.others(), decoded.others());"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = java("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("otherOrder"), "{out}");
    assert!(!out.contains("others()"), "{out}");
}

#[test]
fn names_step_aside() {
    let out = java(
        "m = { others: uint, other-order: uint, * nint => tstr, * uint => uint }\nother = uint",
    );
    assert!(
        out.contains("public List<CddlcOther> cddlcOthers() {"),
        "{out}"
    );
    assert!(out.contains("List<OtherKey> cddlcOtherOrder) {"), "{out}");
}
