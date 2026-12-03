//! RFC 9165's computed literals and `.abnf`, and RFC 9682's tag numbers and
//! simple values given as types and empty data models (dgtlrift/cddlc#137).

use std::path::PathBuf;

use cddlc_ir::{
    lower, Constraint, FieldKey, IrError, LiteralValue, LowerResult, Primitive, TypeDef, TypeRef,
};
use cddlc_parser::parse_cddl;

fn lowered(src: &str) -> Result<LowerResult, IrError> {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    lower(&parsed.value, 16, 64)
}

fn ok(src: &str) -> LowerResult {
    lowered(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn alias_eq(r: &LowerResult, name: &str) -> LiteralValue {
    match r.module.get(name) {
        Some(TypeDef::Alias(a)) => a
            .constraints
            .iter()
            .find_map(|c| match c {
                Constraint::Eq(v) => Some(v.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}: {:?}", a.constraints)),
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn computed_literals_from_rules() {
    let r = ok("a = base .plus 2\nbase = 40\n\
                b = 1.5 .plus 2\nc = 7 .plus 2.9\nd = -3 .plus 1\n\
                e = \"x\" .cat y\ny = \"z\"\n\
                f = \"foo\" .cat '\n  bar\n  baz\n'\n\
                g = (\"a\" .cat \"b\") .cat \"c\"\n");
    assert_eq!(alias_eq(&r, "a"), LiteralValue::Uint(42));
    // A float target stays a float; an integer one takes the floor (RFC 9165 §2.1).
    assert_eq!(alias_eq(&r, "b"), LiteralValue::Float(3.5));
    assert_eq!(alias_eq(&r, "c"), LiteralValue::Uint(9));
    assert_eq!(alias_eq(&r, "d"), LiteralValue::Int(-2));
    assert_eq!(alias_eq(&r, "e"), LiteralValue::Text("xz".into()));
    // RFC 9165 Figure 2: text .cat bytes is text.
    assert_eq!(
        alias_eq(&r, "f"),
        LiteralValue::Text("foo\n  bar\n  baz\n".into())
    );
    assert_eq!(alias_eq(&r, "g"), LiteralValue::Text("abc".into()));
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn det_dedents_spaces() {
    let r = ok("t = \"oid\" .det g\ng = '\n    a = 1\n      b\n\n  '\n");
    assert_eq!(
        alias_eq(&r, "t"),
        LiteralValue::Text("oid\na = 1\n  b\n\n".into())
    );
}

#[test]
fn computed_map_keys() {
    let r = ok("m = { (0 .plus 1) => int, (X .plus 1) => tstr, k => uint }\nX = 5\nk = \"key\"\n");
    let Some(TypeDef::Struct(s)) = r.module.get("m") else {
        panic!()
    };
    let keys: Vec<&FieldKey> = s.fields.iter().map(|f| &f.key).collect();
    assert_eq!(
        keys,
        [
            &FieldKey::Uint(1),
            &FieldKey::Uint(6),
            &FieldKey::Text("key".into())
        ]
    );
    assert!(s.rest.is_none());
}

/// RFC 9165 Figure 1: a generic group with computed keys, in a map twice.
#[test]
fn figure_1_intervals() {
    let r = ok("rect = {\n  interval<X>\n  interval<Y>\n}\n\
                interval<BASE> = (\n  BASE => int\n  (BASE .plus 1) => int\n  ? (BASE .plus 2) => int\n)\n\
                X = 0\nY = 3\n");
    let Some(TypeDef::Struct(s)) = r.module.get("rect") else {
        panic!("{:?}", r.module.get("rect"))
    };
    let keys: Vec<(FieldKey, bool)> = s
        .fields
        .iter()
        .map(|f| {
            (
                f.key.clone(),
                matches!(f.occurrence, cddlc_ir::Occurrence::Optional),
            )
        })
        .collect();
    assert_eq!(
        keys,
        (0..6)
            .map(|n| (FieldKey::Uint(n), n % 3 == 2))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_literal_generic_argument_keeps_its_value() {
    let r = ok("s = g<1>\ng<B> = { a: B .plus 1 }\n");
    let Some(TypeDef::Struct(st)) = r.module.get("s").or_else(|| r.module.get("g_1")) else {
        panic!("{:?}", r.module.types.keys().collect::<Vec<_>>())
    };
    assert!(
        st.fields[0]
            .constraints
            .contains(&Constraint::Eq(LiteralValue::Uint(2))),
        "{:?}",
        st.fields[0]
    );
}

#[test]
fn a_generic_tag_takes_its_argument() {
    let r = ok("s = t<tstr>\nt<x> = #6.1(x)\n");
    let tagged = r.module.types.values().any(|d| {
        matches!(d, TypeDef::Alias(a) if a.tagged.map(|t| t.0) == Some(1)
            && a.ty == TypeRef::Primitive(Primitive::Tstr))
    });
    assert!(tagged, "{:?}", r.module.types);
}

#[test]
fn abnf_becomes_a_regexp_for_generated_code() {
    let r = ok("d = tstr .abnf (\"d\" .cat '\nd = 2DIGIT\nDIGIT = %x30-39\n')\n");
    let Some(TypeDef::Alias(a)) = r.module.get("d") else {
        panic!()
    };
    assert!(
        a.constraints
            .iter()
            .any(|c| matches!(c, Constraint::Abnf { bytes: false, .. })),
        "{:?}",
        a.constraints
    );
    assert!(
        a.constraints.iter().any(
            |c| matches!(c, Constraint::Regexp { pattern, .. } if pattern == "(?:(?:(?:[0-9])){2})")
        ),
        "{:?}",
        a.constraints
    );
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn abnf_without_a_regexp_warns() {
    for src in [
        "p = tstr .abnf \"p\\np = %x28 *p %x29\"\n", // recursive
        "o = bstr .abnfb \"o\\no = %x80-ff\"\n",     // bytes
    ] {
        let r = ok(src);
        assert!(
            r.warnings.iter().any(|w| w
                .message
                .contains("checked by cddlc validate, not by generated code")),
            "{src}: {:?}",
            r.warnings
        );
        let def = r.module.types.values().next().expect("one");
        let TypeDef::Alias(a) = def else { panic!() };
        assert!(!a
            .constraints
            .iter()
            .any(|c| matches!(c, Constraint::Regexp { .. })));
    }
}

#[test]
fn bad_abnf_is_an_error() {
    let Err(e) = lowered("t = tstr .abnf \"DIGIT\"\n") else {
        panic!("an undefined rule is an error")
    };
    assert!(matches!(e, IrError::InvalidAbnf { .. }), "{e}");
    assert!(e.to_string().contains("doesn't define"), "{e}");
}

#[test]
fn tag_number_ranges_are_checked_by_validate() {
    let r = ok("ct = #6.<n>(bstr)\nn = 1668546817..1668612095 / 7\n");
    let Some(TypeDef::Alias(a)) = r.module.get("ct") else {
        panic!()
    };
    assert_eq!(a.ty, TypeRef::Primitive(Primitive::Any));
    assert_eq!(
        a.constraints,
        vec![Constraint::TagNumbers {
            numbers: vec![(7, 7), (1668546817, 1668612095)],
            ty: Box::new(TypeRef::Primitive(Primitive::Bstr)),
            constraints: vec![],
        }]
    );
    assert!(r.warnings[0].message.contains("cddlc validate checks"));
}

#[test]
fn simple_values_given_as_types() {
    let r = ok("b = #7.<20..21>\nh = #7.<25>\nt = #7.<V>\nV = 21\nany7 = #7.<0..19>\n");
    let ty = |n: &str| match r.module.get(n) {
        Some(TypeDef::Alias(a)) => (a.ty.clone(), a.constraints.clone()),
        other => panic!("{other:?}"),
    };
    assert_eq!(ty("b").0, TypeRef::Primitive(Primitive::Bool));
    assert_eq!(ty("h").0, TypeRef::Primitive(Primitive::Float16));
    assert_eq!(
        ty("t"),
        (
            TypeRef::Primitive(Primitive::Bool),
            vec![Constraint::Eq(LiteralValue::Bool(true))]
        )
    );
    assert_eq!(ty("any7").0, TypeRef::Primitive(Primitive::Any));
    assert_eq!(r.warnings.len(), 1, "{:?}", r.warnings);
}

#[test]
fn a_data_model_needs_a_rule() {
    let Err(e) = lowered("; only a comment\n") else {
        panic!("no rules is an error")
    };
    assert!(matches!(e, IrError::NoRules { .. }), "{e}");
    assert!(e.to_string().contains("RFC 9682"), "{e}");
}
