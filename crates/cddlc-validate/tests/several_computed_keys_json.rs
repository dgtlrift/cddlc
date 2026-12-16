//! Several members with computed keys, read from JSON: an object's keys are
//! text, so an integer key comes as its decimal text (dgtlrift/cddlc#136,
//! dgtlrift/cddlc#176). From CBOR, text stays text.

use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::{validate_from, Source, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

const ETIME: &str = r#"
etime-framework = {
  uint => any
  * (nint/text) => any
  * uint => any
}
"#;

fn json(src: &str) -> Value {
    Value::from(serde_json::from_str::<serde_json::Value>(src).expect("json"))
}

fn ok(m: &IrModule, v: &Value, source: Source) -> bool {
    validate_from(m, Some("etime-framework"), v, source).is_ok()
}

#[test]
fn a_decimal_text_key_is_an_integer_key_in_json() {
    let m = lower(ETIME);
    assert!(ok(&m, &json(r#"{"0": 1}"#), Source::Json));
    assert!(ok(
        &m,
        &json(r#"{"0": 1, "-1": 2, "x": 3, "4": 4}"#),
        Source::Json
    ));
}

#[test]
fn only_the_canonical_decimal_form_counts() {
    let m = lower(ETIME);
    // "007" and "+1" are text, not 7 and 1: no base time.
    assert!(!ok(&m, &json(r#"{"007": 1}"#), Source::Json));
    assert!(!ok(&m, &json(r#"{"+1": 1}"#), Source::Json));
}

#[test]
fn text_stays_text_in_cbor() {
    let m = lower(ETIME);
    let v = Value::Map(vec![(Value::Text("0".into()), Value::Uint(1))]);
    assert!(!ok(&m, &v, Source::Cbor));
    let v = Value::Map(vec![(Value::Uint(0), Value::Uint(1))]);
    assert!(ok(&m, &v, Source::Cbor));
}
