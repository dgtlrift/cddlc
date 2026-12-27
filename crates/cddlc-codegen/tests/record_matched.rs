//! `record_backtracks` and `record_member_bounds`: which records are matched
//! by type, and each member's bounds (dgtlrift/cddlc#134).

use std::path::PathBuf;

use cddlc_codegen::{
    record_backtracks, record_member_bounds, record_optionals_before, record_repeated,
};
use cddlc_ir::{lower, StructDef, TypeDef};
use cddlc_parser::parse_cddl;

fn record(src: &str, rule: &str) -> StructDef {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    match m.get(rule) {
        Some(TypeDef::Struct(s)) => s.clone(),
        _ => panic!("not a struct"),
    }
}

#[test]
fn a_repeated_member_beside_an_optional_one_is_matched() {
    let s = record("r = [t: uint, ? i: bstr, * o: tstr]", "r");
    assert!(record_backtracks(&s));
    // The counting paths don't apply to it.
    assert_eq!(record_repeated(&s), None);
    assert_eq!(record_optionals_before(&s), None);
}

#[test]
fn two_repeated_members_are_matched() {
    let s = record("r = [* a: uint, sep: tstr, + b: uint]", "r");
    assert!(record_backtracks(&s));
    assert_eq!(record_repeated(&s), None);
}

#[test]
fn two_optional_members_are_matched() {
    // Which one three items hold, only their types say (dgtlrift/cddlc#521).
    for src in [
        "r = [a: uint, ? b: tstr, ? c: tstr]",
        "r = [a: uint, ? b: bstr, c: tstr, ? d: tstr]",
    ] {
        assert!(record_backtracks(&record(src, "r")), "{src}");
    }
}

#[test]
fn records_the_length_says_are_not_matched() {
    for src in [
        "r = [a: uint, * b: uint, c: tstr]",
        "r = [a: uint, ? b: tstr, c: tstr]",
        "r = [a: uint, b: tstr]",
        "r = { a: uint, * b: tstr }",
    ] {
        assert!(!record_backtracks(&record(src, "r")), "{src}");
    }
}

#[test]
fn each_members_bounds() {
    let s = record(
        "r = [a: uint, ? b: tstr, * c: uint, 1*2 d: tstr, + e: uint]",
        "r",
    );
    assert_eq!(
        record_member_bounds(&s),
        vec![
            (1, Some(1)),
            (0, Some(1)),
            (0, None),
            (1, Some(2)),
            (1, None)
        ]
    );
}
