//! A map with several computed members walks its other entries in wire order
//! (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn ts(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    NodeJsBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn several_members_get_the_walk() {
    let out = ts("m = { * nint => tstr, * uint => uint }");
    assert!(
        out.contains("readonly other_order?: ReadonlyArray<MOtherKey>;"),
        "{out}"
    );
    assert!(out.contains("export type MOther ="), "{out}");
    assert!(out.contains("export type MOtherKey ="), "{out}");
    assert!(
        out.contains("export function mOthers(val: M): MOther[] {"),
        "{out}"
    );
    assert!(
        out.contains("order.push({ member: \"extra_2\", key: k });"),
        "{out}"
    );
    assert!(
        out.contains(
            "Object.defineProperty(out, \"other_order\", { value: order, enumerable: false });"
        ),
        "{out}"
    );
    assert!(
        out.contains("expect(mOthers(decoded)).toEqual(mOthers(original));"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = ts("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("other_order"), "{out}");
    assert!(!out.contains("Others("), "{out}");
}

#[test]
fn names_step_aside() {
    let out = ts("m = { other_order: uint, * nint => tstr, * uint => uint }\nm-other = uint");
    assert!(out.contains("export type CddlcMOther ="), "{out}");
    assert!(
        out.contains("readonly cddlc_other_order?: ReadonlyArray<MOtherKey>;"),
        "{out}"
    );
}
