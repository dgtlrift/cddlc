//! A tag number given as a type (RFC 9682 §3.2, dgtlrift/cddlc#137): one
//! number (a literal, or a rule that is one) is that tag; a type of several
//! numbers is any tag, as `#6` is, with a warning that it isn't checked.

use std::path::PathBuf;

use cddlc_ir::{lower, CborTag, Primitive, TypeDef, TypeRef};
use cddlc_parser::parse_cddl;

fn lowered(src: &str) -> cddlc_ir::LowerResult {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    lower(&parsed.value, 16, 64).expect("lower")
}

#[test]
fn one_number_is_that_tag() {
    let r = lowered("TAG = 1234\nfixed = #6.<TAG>(tstr)\nlit = #6.<42>(uint)");
    let Some(TypeDef::Alias(a)) = r.module.get("fixed") else {
        panic!("{:?}", r.module.get("fixed"))
    };
    assert_eq!(a.tagged, Some(CborTag(1234)));
    assert_eq!(a.ty, TypeRef::Primitive(Primitive::Tstr));
    let Some(TypeDef::Alias(l)) = r.module.get("lit") else {
        panic!()
    };
    assert_eq!(l.tagged, Some(CborTag(42)));
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn a_member_with_one_number_is_tagged() {
    let r = lowered("TAG = 7\nm = { a: #6.<TAG>(int) }");
    let Some(TypeDef::Struct(s)) = r.module.get("m") else {
        panic!()
    };
    assert_eq!(
        s.fields[0].ty,
        TypeRef::Tagged(CborTag(7), Box::new(TypeRef::Primitive(Primitive::Int)))
    );
}

#[test]
fn several_numbers_are_any_tag_with_a_warning() {
    let r = lowered("open = #6.<uint>(bstr)\nm = { a: #6.<1..5>(tstr), b: #6.<uint>(int) }");
    let Some(TypeDef::Alias(a)) = r.module.get("open") else {
        panic!()
    };
    assert_eq!(a.ty, TypeRef::Primitive(Primitive::Any));
    let Some(TypeDef::Struct(s)) = r.module.get("m") else {
        panic!()
    };
    assert_eq!(s.fields[0].ty, TypeRef::Primitive(Primitive::Any));
    // One warning per rule.
    let rules: Vec<_> = r.warnings.iter().filter_map(|w| w.rule.clone()).collect();
    assert_eq!(rules, ["open", "m"], "{:?}", r.warnings);
    assert!(r.warnings[0].message.contains("RFC 9682"));
}
