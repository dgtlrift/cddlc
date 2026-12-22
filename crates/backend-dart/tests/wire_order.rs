//! A map with several computed members records its other entries' wire order
//! and walks them (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn dart(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn several_members_get_the_walk() {
    let out = dart("m = { * nint => tstr, * uint => uint }");
    assert!(
        out.contains("final List<(MOtherMember, Object?)> otherOrder;"),
        "{out}"
    );
    assert!(out.contains("this.otherOrder = const [],"), "{out}");
    assert!(out.contains("enum MOtherMember { extra, extra2 }"), "{out}");
    assert!(out.contains("class MOther {"), "{out}");
    assert!(out.contains("List<MOther> get others {"), "{out}");
    assert!(
        out.contains("order.add((MOtherMember.extra2, k.$1));"),
        "{out}"
    );
    assert!(out.contains("otherOrder: order,"), "{out}");
    assert!(
        out.contains("expect(decoded.otherOrder.length, equals(decoded.others.length));"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = dart("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("otherOrder"), "{out}");
    assert!(!out.contains("get others"), "{out}");
}

#[test]
fn names_step_aside() {
    let out = dart(
        "m = { others: uint, other-order: uint, * nint => tstr, * uint => uint }\nm-other = uint",
    );
    assert!(out.contains("class CddlcMOther {"), "{out}");
    assert!(out.contains("enum MOtherMember {"), "{out}");
    assert!(out.contains("List<CddlcMOther> get cddlcOthers {"), "{out}");
    assert!(out.contains("cddlcOtherOrder;"), "{out}");
}
