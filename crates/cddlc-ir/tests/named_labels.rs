//! A member keyed by a rule that names an integer label is named after the
//! rule, as SenML, COSE and CWT write their labels (dgtlrift/cddlc#367).

use std::path::PathBuf;

use cddlc_ir::{lower, FieldKey, IrModule, TypeDef};
use cddlc_parser::parse_cddl;

fn lower_src(src: &str) -> IrModule {
    let parsed = parse_cddl(src, PathBuf::from("test.cddl")).expect("parse failed");
    lower(&parsed.value, 16, 64).expect("lower failed").module
}

/// `rule`'s members: name and key.
fn members(m: &IrModule, rule: &str) -> Vec<(String, FieldKey)> {
    match m.get(rule) {
        Some(TypeDef::Struct(s)) => s
            .fields
            .iter()
            .map(|f| (f.name.to_string(), f.key.clone()))
            .collect(),
        other => panic!("{rule}: expected a struct, got {other:?}"),
    }
}

#[test]
fn integer_labels_are_named_after_their_rules() {
    let m = lower_src(
        "record = { ? base-name => tstr, ? name => tstr, ? value => float }\n\
         base-name = -2\n\
         name = 0\n\
         value = 2",
    );
    assert_eq!(
        members(&m, "record"),
        vec![
            ("base-name".into(), FieldKey::Int(-2)),
            ("name".into(), FieldKey::Uint(0)),
            ("value".into(), FieldKey::Uint(2)),
        ]
    );
}

#[test]
fn literal_labels_keep_their_numbers() {
    let m = lower_src("record = { ? 1 => int, ? -3 => tstr }");
    let names: Vec<String> = members(&m, "record").into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["field_1", "field_minus3"]);
}

#[test]
fn a_label_computed_from_rules_keeps_its_number() {
    // Not a plain rule reference: the sum has no one name.
    let m = lower_src("record = { a: int, ? (base .plus 1) => int }\nbase = 4");
    let names: Vec<String> = members(&m, "record").into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["a", "field_5"]);
}

#[test]
fn a_rule_name_that_clashes_keeps_its_number() {
    let m = lower_src("record = { name: tstr, ? name-label => int }\nname-label = 0\nname = tstr");
    let names: Vec<String> = members(&m, "record").into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["name", "name-label"]);

    let m = lower_src("record = { label: tstr, ? the-label => int }\nthe-label = 0");
    let names: Vec<String> = members(&m, "record").into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["label", "the-label"]);

    let m = lower_src("record = { the_label: tstr, ? the-label => int }\nthe-label = 0");
    let names: Vec<String> = members(&m, "record").into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["the_label", "field_0"]);
}

#[test]
fn group_choice_alternatives_are_named_too() {
    let m = lower_src(
        "record = { ? name => tstr, ? (value => float // string-value => tstr) }\n\
         name = 0\n\
         value = 2\n\
         string-value = 3",
    );
    let all: Vec<String> = m
        .types
        .values()
        .filter_map(|d| match d {
            TypeDef::Struct(s) => Some(
                s.fields
                    .iter()
                    .map(|f| f.name.to_string())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    for want in ["name", "value", "string-value"] {
        assert!(all.iter().any(|n| n == want), "{want} in {all:?}");
    }
    assert!(!all.iter().any(|n| n.starts_with("field_")), "{all:?}");
}
