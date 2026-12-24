//! A text key's `.regexp` and `.size` stay with its computed member when the
//! key is held as `tstr` (dgtlrift/cddlc#136): `key_constraints`.

use std::path::PathBuf;

use cddlc_ir::{lower, Constraint, Primitive, TypeDef, TypeRef};
use cddlc_parser::parse_cddl;

fn key_constraints(src: &str, rule: &str) -> Vec<(TypeRef, Vec<Constraint>)> {
    let parsed = parse_cddl(src, PathBuf::from("test.cddl")).expect("parse failed");
    let r = lower(&parsed.value, 16, 64).expect("lower failed");
    let Some(TypeDef::Struct(s)) = r.module.get(rule) else {
        panic!("{rule}: expected a struct")
    };
    s.rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| (r.key_ty.clone(), r.key_constraints.clone()))
        .collect()
}

fn regexp(pattern: &str) -> Constraint {
    Constraint::Regexp {
        pattern: pattern.into(),
        hook: None,
    }
}

const TSTR: TypeRef = TypeRef::Primitive(Primitive::Tstr);

#[test]
fn an_inline_constrained_key_keeps_its_constraint() {
    let keys = key_constraints(
        r#"m = { a: int, * (tstr .regexp "x-.*") => text, * tstr => int }"#,
        "m",
    );
    assert_eq!(keys, vec![(TSTR, vec![regexp("x-.*")]), (TSTR, vec![])]);
}

#[test]
fn a_named_constrained_key_keeps_its_constraint() {
    let keys = key_constraints(
        "m = { * xkey => text, + (tstr .size 3) => bool }\nxkey = tstr .regexp \"x-.*\"",
        "m",
    );
    assert_eq!(
        keys,
        vec![
            (TSTR, vec![regexp("x-.*")]),
            (TSTR, vec![Constraint::SizeExact(3)])
        ]
    );
}

#[test]
fn an_alias_of_a_constrained_alias_keeps_both() {
    let keys = key_constraints(
        "m = { a: int, * k2 => text }\nk2 = k1 .size (1..8)\nk1 = tstr .regexp \"[a-z]+\"",
        "m",
    );
    assert_eq!(keys.len(), 1);
    let (ty, cs) = &keys[0];
    assert_eq!(ty, &TSTR);
    assert!(cs.contains(&regexp("[a-z]+")), "{cs:?}");
    assert!(
        cs.iter().any(|c| matches!(c, Constraint::SizeRange { .. })),
        "{cs:?}"
    );
}
