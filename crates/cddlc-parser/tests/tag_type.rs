//! A tag number given as a type (RFC 9682 §3.2, dgtlrift/cddlc#137):
//! `#6.<type>(inner)`.

use std::path::PathBuf;

use cddlc_parser::{parse_cddl, RuleKind, Type2};

fn base(src: &str) -> Type2 {
    let m = parse_cddl(src, PathBuf::from("t.cddl"))
        .expect("parse")
        .value;
    match &m.rules[0].node.kind {
        RuleKind::Type { ty, .. } => ty.node.choices[0].node.base.node.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_tag_number_type_parses() {
    for src in [
        "t = #6.<TAG>(scope)",
        "t = #6.<uint>(bstr)",
        "t = #6.< 1234 >( tstr )",
        "t = #6.<1..5>([* int])",
    ] {
        assert!(matches!(base(src), Type2::TaggedBy { .. }), "{src}");
    }
}

#[test]
fn a_tag_number_stays_a_number() {
    assert!(matches!(
        base("t = #6.1(tstr)"),
        Type2::Tagged { tag: 1, .. }
    ));
}

#[test]
fn an_unclosed_tag_type_is_an_error() {
    assert!(parse_cddl("t = #6.<uint(tstr)", PathBuf::from("t.cddl")).is_err());
}
