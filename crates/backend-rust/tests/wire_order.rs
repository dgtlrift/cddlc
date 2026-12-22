//! A map with several computed members walks its other entries in wire order
//! (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_rust::RustBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn lib(src: &str, opts: &CodegenOptions) -> String {
    let parsed = parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    RustBackend
        .generate(&lowered.module, opts)
        .expect("generate")
        .files[1]
        .content
        .clone()
}

#[test]
fn several_members_get_the_walk() {
    let out = lib(
        "m = { * nint => tstr, * uint => uint }",
        &CodegenOptions::default(),
    );
    assert!(out.contains("pub struct WireOrder<L>(pub L);"), "{out}");
    assert!(
        out.contains("pub other_order: cddlc_runtime::WireOrder<Vec<MOtherKey>>,"),
        "{out}"
    );
    assert!(out.contains("pub enum MOtherKey {"), "{out}");
    assert!(out.contains("pub enum MOther<'a> {"), "{out}");
    assert!(
        out.contains("pub fn others(&self) -> impl Iterator<Item = MOther<'_>> + '_ {"),
        "{out}"
    );
    assert!(
        out.contains("cddlc_order.push(MOtherKey::Extra2(held));"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = lib(
        "m = { a: uint, * tstr => uint }",
        &CodegenOptions::default(),
    );
    assert!(!out.contains("WireOrder"), "{out}");
    assert!(!out.contains("fn others"), "{out}");
}

#[test]
fn names_step_aside() {
    // A rule takes the walk's enum name; a member takes its field name.
    let out = lib(
        "m = { other_order: uint, * nint => tstr, * uint => uint }\nm-other = uint",
        &CodegenOptions::default(),
    );
    assert!(out.contains("pub enum CddlcMOther<'a> {"), "{out}");
    assert!(out.contains("pub enum MOtherKey {"), "{out}");
    assert!(
        out.contains("pub cddlc_other_order: cddlc_runtime::WireOrder<"),
        "{out}"
    );
}

#[test]
fn no_std_bounds_the_order() {
    let opts = CodegenOptions {
        no_std: true,
        ..CodegenOptions::default()
    };
    let out = lib("m = { * nint => tstr, * uint => uint }", &opts);
    assert!(
        out.contains("cddlc_runtime::WireOrder<heapless::Vec<MOtherKey, "),
        "{out}"
    );
}
