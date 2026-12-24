//! `key_is_integer`: which map keys a JSON object writes in decimal
//! (dgtlrift/cddlc#437, RFC 8727).

use std::path::PathBuf;

use cddlc_codegen::key_is_integer;
use cddlc_ir::{lower, TypeDef};
use cddlc_parser::parse_cddl;

fn key_of(src: &str, table: &str) -> bool {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let Some(TypeDef::Map(t)) = m.get(table) else {
        panic!("{table} isn't a table")
    };
    key_is_integer(&t.key_ty, &m)
}

#[test]
fn integer_keys_through_aliases() {
    assert!(key_of("t = { * uint => text }\n", "t"));
    assert!(key_of("t = { * k => text }\nk = 64\n", "t"));
    assert!(key_of("t = { * k => text }\nk = j\nj = int .lt 10\n", "t"));
    assert!(!key_of("t = { * text => text }\n", "t"));
    assert!(!key_of("t = { * k => text }\nk = tstr .size 2\n", "t"));
}

/// `key_may_be_integer`: a key one of whose alternatives is an integer (RFC
/// 9597's `Claim-Label = int / text`, dgtlrift/cddlc#447).
#[test]
fn a_key_with_an_integer_alternative_may_be_integer() {
    let may = |src: &str| {
        let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
        let m = lower(&parsed.value, 16, 64).expect("lower").module;
        let Some(TypeDef::Map(t)) = m.get("t") else {
            panic!("t isn't a table")
        };
        cddlc_codegen::key_may_be_integer(&t.key_ty, &m)
    };
    assert!(may("t = { * k => any }\nk = int / text\n"));
    assert!(may("t = { * uint => any }\n"));
    assert!(!key_of("t = { * k => any }\nk = int / text\n", "t"));
    assert!(!may("t = { * text => any }\n"));
    assert!(!may("t = { * k => any }\nk = text / bstr\n"));
}
