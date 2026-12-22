//! A map with several computed members walks its other entries in wire order
//! (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_go::GoBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// The generated source and tests.
fn go(src: &str) -> (String, String) {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = GoBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate");
    let pick = |test: bool| {
        out.files
            .iter()
            .filter(|f| f.path.ends_with(".go") && f.path.ends_with("_test.go") == test)
            .map(|f| f.content.as_str())
            .collect::<String>()
    };
    (pick(false), pick(true))
}

#[test]
fn several_members_get_the_walk() {
    let (src, tests) = go("m = { * nint => tstr, * uint => uint }");
    assert!(src.contains("OtherOrder []MOtherKey"), "{src}");
    assert!(src.contains("type MOther struct {"), "{src}");
    assert!(src.contains("type MOtherKey struct {"), "{src}");
    assert!(src.contains("func (v M) Others() []MOther {"), "{src}");
    assert!(
        src.contains("out.OtherOrder = append(out.OtherOrder, MOtherKey{\"Extra2\", kx})"),
        "{src}"
    );
    assert!(
        tests.contains("clearOtherOrder(reflect.ValueOf(&got).Elem())"),
        "{tests}"
    );
    assert!(tests.contains("func TestMOthersInWireOrder("), "{tests}");
}

#[test]
fn one_member_does_not() {
    let (src, tests) = go("m = { a: uint, * tstr => uint }");
    assert!(!src.contains("OtherOrder"), "{src}");
    assert!(!src.contains("Others()"), "{src}");
    assert!(!tests.contains("clearOtherOrder"), "{tests}");
    assert!(!tests.contains("\"strings\""), "{tests}");
}

#[test]
fn names_step_aside() {
    let (src, _) = go(
        "m = { others: uint, other-order: uint, * nint => tstr, * uint => uint }\nm-other = uint",
    );
    assert!(
        src.contains("func (v M) CddlcOthers() []CddlcMOther {"),
        "{src}"
    );
    assert!(src.contains("CddlcOtherOrder []MOtherKey"), "{src}");
}
