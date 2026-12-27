//! A record with more than one optional member is matched by type, not read by
//! counting (dgtlrift/cddlc#521): `[a, ? b, c, ? d]` with three items holds `b`
//! or `d`, and only the items' types say which.
use std::path::PathBuf;

use cddlc_ir::{IrModule, TypeDef};
use cddlc_validate::{validate_from, Source, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn ok(m: &IrModule, ty: &str, items: Vec<Value>) -> bool {
    validate_from(m, Some(ty), &Value::Array(items), Source::Cbor).is_ok()
}

fn t(s: &str) -> Value {
    Value::Text(s.into())
}

fn b(x: &[u8]) -> Value {
    Value::Bytes(x.to_vec())
}

const COUNTERSIGNED: &str = "countersigned = [context: tstr, body: bstr, ? sign: bstr, \
                             aad: bstr, payload: tstr, ? other: [+ bstr]]\n";

#[test]
fn a_later_optional_without_an_earlier_one() {
    let m = lower(COUNTERSIGNED);
    let other = Value::Array(vec![b(b"\x03")]);
    // Neither, both, each one alone.
    assert!(ok(
        &m,
        "countersigned",
        vec![t("p"), b(b"\x01"), b(b"\x02"), t("x")]
    ));
    assert!(ok(
        &m,
        "countersigned",
        vec![
            t("p"),
            b(b"\x01"),
            b(b"\x09"),
            b(b"\x02"),
            t("x"),
            other.clone()
        ]
    ));
    assert!(ok(
        &m,
        "countersigned",
        vec![t("p"), b(b"\x01"), b(b"\x09"), b(b"\x02"), t("x")]
    ));
    assert!(ok(
        &m,
        "countersigned",
        vec![t("p"), b(b"\x01"), b(b"\x02"), t("x"), other.clone()]
    ));
    // Still wrong: a member's type, or too few items.
    assert!(!ok(
        &m,
        "countersigned",
        vec![t("p"), b(b"\x01"), t("x"), other]
    ));
    assert!(!ok(
        &m,
        "countersigned",
        vec![t("p"), b(b"\x01"), b(b"\x02")]
    ));
}

#[test]
fn trailing_optionals_of_different_types() {
    let m = lower("r = [a: uint, ? c: uint, ? d: tstr]\n");
    assert!(ok(&m, "r", vec![Value::Uint(1), t("x")]));
    assert!(ok(&m, "r", vec![Value::Uint(1), Value::Uint(2), t("x")]));
    assert!(ok(&m, "r", vec![Value::Uint(1), Value::Uint(2)]));
    assert!(!ok(&m, "r", vec![Value::Uint(1), t("x"), Value::Uint(2)]));
}

#[test]
fn every_backend_matches_them_too() {
    let m = lower(COUNTERSIGNED);
    let Some(TypeDef::Struct(s)) = m.get("countersigned") else {
        panic!("not a struct")
    };
    assert!(cddlc_ir::record_backtracks(s));
    // One optional member is still read by counting.
    let m = lower("sig = [context: tstr, ? sign: bstr, aad: bstr]\n");
    let Some(TypeDef::Struct(s)) = m.get("sig") else {
        panic!("not a struct")
    };
    assert!(!cddlc_ir::record_backtracks(s));
}
