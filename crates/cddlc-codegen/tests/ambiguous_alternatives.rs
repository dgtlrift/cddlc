//! `decodes_as_earlier`: which alternatives' values an earlier alternative
//! takes too, so a roundtrip test compares encodings; and `reaches_itself`
//! (dgtlrift/cddlc#445, COSE).

use std::path::PathBuf;

use cddlc_codegen::{decodes_as_earlier, reaches_itself};
use cddlc_ir::{lower, IrModule, TypeDef};
use cddlc_parser::parse_cddl;

fn module(src: &str) -> IrModule {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    lower(&parsed.value, 16, 64).expect("lower").module
}

/// Whether each of `name`'s alternatives decodes as an earlier one.
fn ambiguous(src: &str, name: &str) -> Vec<bool> {
    let m = module(src);
    let Some(TypeDef::Enum(e)) = m.get(name) else {
        panic!("{name} isn't a choice")
    };
    e.variants
        .iter()
        .map(|v| decodes_as_earlier(e, v, &m))
        .collect()
}

#[test]
fn two_byte_strings_are_ambiguous() {
    let src = "m = bstr .cbor h / bstr .size 0\nh = { * int => any }\n";
    assert_eq!(ambiguous(src, "m"), [false, true]);
}

#[test]
fn arrays_of_the_same_types_are_ambiguous() {
    let src = "msg = mac0 / sign1\nmac0 = [p: bstr, u: { * int => any }, payload: bstr / nil, tag: bstr]\nsign1 = [p: bstr, u: { * int => any }, payload: bstr / nil, sig: bstr]\n";
    assert_eq!(ambiguous(src, "msg"), [false, true]);
}

#[test]
fn different_types_are_not() {
    assert_eq!(
        ambiguous("x = int / tstr / bstr\n", "x"),
        [false, false, false]
    );
    assert_eq!(
        ambiguous("x = [a: int, b: int] / [a: tstr, b: tstr]\n", "x"),
        [false, false]
    );
    // An array of one more required member.
    assert_eq!(
        ambiguous("x = [a: int, b: int] / [a: int, b: int, c: int]\n", "x"),
        [false, false]
    );
}

#[test]
fn literals_are_not() {
    assert_eq!(
        ambiguous("x = \"a\" / \"b\" / 1\n", "x"),
        [false, false, false]
    );
}

#[test]
fn tags_tell_alternatives_apart() {
    let src = "x = a / b\na = #6.17([int])\nb = #6.18([int])\n";
    assert_eq!(ambiguous(src, "x"), [false, false]);
}

#[test]
fn a_type_that_holds_itself() {
    let m = module("node = { kids: [* node] }\nleaf = { n: uint }\nwrap = [leaf]\n");
    assert!(reaches_itself("node", &m));
    assert!(!reaches_itself("leaf", &m));
    assert!(!reaches_itself("wrap", &m));
}
