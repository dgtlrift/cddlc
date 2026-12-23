//! A group repeated in a map (`* g`, `+ (k: v)`, `* $$socket`;
//! dgtlrift/cddlc#135): its members, each repeated as the group is. One with a
//! fixed key appears at most once (dgtlrift/cddlc#184); one with a computed
//! key holds the entries the repeats give.

use std::path::PathBuf;

use cddlc_ir::{lower, LowerResult, Occurrence, TypeDef};
use cddlc_parser::parse_cddl;

fn lower_src(src: &str) -> Result<LowerResult, cddlc_ir::IrError> {
    let parsed = parse_cddl(src, PathBuf::from("test.cddl")).expect("parse failed");
    lower(&parsed.value, 16, 64)
}

fn member(r: &LowerResult, rule: &str, name: &str) -> Occurrence {
    let Some(TypeDef::Struct(s)) = r.module.get(rule) else {
        panic!("{rule}: expected a struct")
    };
    s.fields
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("{rule}.{name}: {:?}", s.fields))
        .occurrence
        .clone()
}

fn rests(r: &LowerResult, rule: &str) -> Vec<(u64, Option<u64>)> {
    let Some(TypeDef::Struct(s)) = r.module.get(rule) else {
        panic!("{rule}: expected a struct")
    };
    s.rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| cddlc_ir::member_bounds(&r.occurrence))
        .collect()
}

#[test]
fn a_computed_key_repeats_with_its_group() {
    // RFC 9393's `* any-attribute`.
    let r = lower_src(
        "m = { ? lang: tstr, * any-attribute }\nany-attribute = ( label => tstr / int )\nlabel = tstr / int",
    )
    .unwrap();
    assert_eq!(rests(&r, "m"), vec![(0, None)]);
    assert!(matches!(member(&r, "m", "lang"), Occurrence::Optional));
}

#[test]
fn bounds_multiply() {
    let r = lower_src("m = { a: uint, 2*3 g }\ng = ( 1*2 tstr => uint, ? int => tstr )").unwrap();
    assert_eq!(rests(&r, "m"), vec![(2, Some(6)), (0, Some(3))]);
}

#[test]
fn a_fixed_key_appears_at_most_once() {
    let r = lower_src("m = { a: uint, * g, + h }\ng = ( b: tstr )\nh = ( c: uint, ? d: uint )")
        .unwrap();
    assert!(matches!(member(&r, "m", "b"), Occurrence::Optional));
    assert!(matches!(member(&r, "m", "c"), Occurrence::Required));
    assert!(matches!(member(&r, "m", "d"), Occurrence::Optional));
    let Err(e) = lower_src("m = { a: uint, 2* g }\ng = ( b: tstr )") else {
        panic!("expected an error")
    };
    assert!(e.to_string().contains("a map holds a key once"), "{e}");
}

#[test]
fn a_repeated_socket_is_each_of_its_members() {
    // RFC 9581's `* $$ETIME-ELECTIVE`, and an extension point nothing fills.
    let r = lower_src(
        "m = { 1: uint, * $$elective, * $$unused }\n$$elective //= ( -3: uint )\n$$elective //= ( -6: uint )",
    )
    .unwrap();
    let Some(TypeDef::Struct(s)) = r.module.get("m") else {
        panic!("expected a struct")
    };
    assert_eq!(s.fields.len(), 3, "{:?}", s.fields);
    for f in &s.fields[1..] {
        assert!(matches!(f.occurrence, Occurrence::Optional), "{f:?}");
    }
}

#[test]
fn a_repeated_table_group_is_a_table() {
    let r = lower_src("m = { * g }\ng = ( tstr => uint )").unwrap();
    assert!(
        matches!(r.module.get("m"), Some(TypeDef::Map(_))),
        "{:?}",
        r.module.get("m")
    );
}

#[test]
fn a_group_choice_that_must_appear_is_refused() {
    let Err(e) = lower_src("m = { + (a: uint // b: tstr) }") else {
        panic!("expected an error")
    };
    assert!(
        e.to_string()
            .contains("a group choice that must appear in a map"),
        "{e}"
    );
}
