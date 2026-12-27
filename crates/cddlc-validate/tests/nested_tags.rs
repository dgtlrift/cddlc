//! A tag inside a tag keeps both (dgtlrift/cddlc#519): RFC 9277's
//! `#6.55801(#6.1668547250('BOR'))` lost the outer tag, so validation, samples
//! and every language's generated code wanted `1668547250('BOR')` alone.
use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::{sample, validate_from, Source, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn tag(n: u64, v: Value) -> Value {
    Value::Tag(n, Box::new(v))
}

fn ok(m: &IrModule, ty: &str, v: &Value) -> bool {
    validate_from(m, Some(ty), v, Source::Cbor).is_ok()
}

#[test]
fn both_tags_are_needed() {
    let m = lower("td-json-header = #6.55801(#6.1668547250('BOR'))\n");
    let bor = Value::Bytes(b"BOR".to_vec());
    assert!(ok(
        &m,
        "td-json-header",
        &tag(55801, tag(1668547250, bor.clone()))
    ));
    assert!(!ok(&m, "td-json-header", &tag(1668547250, bor.clone())));
    assert!(!ok(&m, "td-json-header", &tag(55801, bor.clone())));
    assert!(!ok(&m, "td-json-header", &bor));
    // The literal holds inside.
    assert!(!ok(
        &m,
        "td-json-header",
        &tag(55801, tag(1668547250, Value::Bytes(b"XYZ".to_vec())))
    ));
}

#[test]
fn three_deep_and_a_type_inside() {
    let m = lower("x = #6.1(#6.2(#6.3(uint)))\ny = { a: #6.4(#6.5(tstr)) }\n");
    assert!(ok(&m, "x", &tag(1, tag(2, tag(3, Value::Uint(7))))));
    assert!(!ok(&m, "x", &tag(1, tag(3, Value::Uint(7)))));
    assert!(!ok(&m, "x", &tag(2, tag(3, Value::Uint(7)))));
    let y = Value::Map(vec![(
        Value::Text("a".into()),
        tag(4, tag(5, Value::Text("t".into()))),
    )]);
    assert!(ok(&m, "y", &y));
}

#[test]
fn samples_have_both_tags() {
    let m = lower("td-json-header = #6.55801(#6.1668547250('BOR'))\n");
    let v = sample::sample(&m, Some("td-json-header"), Default::default()).expect("sample");
    assert_eq!(
        v,
        tag(55801, tag(1668547250, Value::Bytes(b"BOR".to_vec())))
    );
}
