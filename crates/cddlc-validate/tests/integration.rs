use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::{validate, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn json(s: &str) -> Value {
    let v: serde_json::Value = serde_json::from_str(s).expect("valid json fixture");
    Value::from(v)
}

fn assert_ok(module: &IrModule, ty: &str, value: &Value) {
    if let Err(errors) = validate(module, Some(ty), value) {
        panic!("expected '{ty}' to validate, got errors: {errors:?}");
    }
}

fn assert_fails(
    module: &IrModule,
    ty: &str,
    value: &Value,
) -> Vec<cddlc_validate::ValidationError> {
    match validate(module, Some(ty), value) {
        Ok(()) => panic!("expected '{ty}' to fail validation, but it passed"),
        Err(errors) => errors,
    }
}

// ── structs.cddl ─────────────────────────────────────────────────────────────

const STRUCTS: &str = include_str!("../../backend-buildtest/schemas/structs.cddl");

#[test]
fn struct_valid() {
    let m = lower(STRUCTS);
    assert_ok(&m, "sensor", &json(r#"{"id":1,"label":"a","value":1.5}"#));
}

#[test]
fn struct_missing_required_field() {
    let m = lower(STRUCTS);
    let errors = assert_fails(&m, "sensor", &json(r#"{"id":1,"label":"a"}"#));
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("missing required field 'value'")),
        "{errors:?}"
    );
}

#[test]
fn struct_unknown_field_rejected() {
    let m = lower(STRUCTS);
    let errors = assert_fails(
        &m,
        "sensor",
        &json(r#"{"id":1,"label":"a","value":1.5,"extra":true}"#),
    );
    assert!(
        errors.iter().any(|e| e.message.contains("unknown field")),
        "{errors:?}"
    );
}

#[test]
fn struct_wrong_field_type() {
    let m = lower(STRUCTS);
    let errors = assert_fails(
        &m,
        "sensor",
        &json(r#"{"id":"nope","label":"a","value":1.5}"#),
    );
    assert!(
        errors.iter().any(|e| e.path_string() == "$.id"),
        "{errors:?}"
    );
}

#[test]
fn struct_optional_field_absent_and_present() {
    let m = lower(STRUCTS);
    assert_ok(&m, "reading", &json(r#"{"sensor-id":1,"value":1.0}"#));
    assert_ok(
        &m,
        "reading",
        &json(r#"{"sensor-id":1,"value":1.0,"unit":"C"}"#),
    );
}

#[test]
fn struct_nested_reference_and_path() {
    let m = lower(STRUCTS);
    assert_ok(
        &m,
        "device",
        &json(r#"{"id":1,"sensor":{"id":2,"label":"x","value":1.0}}"#),
    );

    let errors = assert_fails(
        &m,
        "device",
        &json(r#"{"id":1,"sensor":{"id":2,"label":"x","value":"bad"}}"#),
    );
    assert!(
        errors.iter().any(|e| e.path_string() == "$.sensor.value"),
        "{errors:?}"
    );
}

// ── aliases.cddl ─────────────────────────────────────────────────────────────

const ALIASES: &str = include_str!("../../backend-buildtest/schemas/aliases.cddl");

#[test]
fn alias_simple() {
    let m = lower(ALIASES);
    assert_ok(&m, "device-id", &json("5"));
    assert_fails(&m, "device-id", &json(r#""five""#));
}

#[test]
fn alias_size_violation() {
    let m = lower(ALIASES);
    let exactly_32 = "x".repeat(32);
    let too_short = "x".repeat(10);

    assert_ok(&m, "device-name", &json(&format!("\"{exactly_32}\"")));
    let errors = assert_fails(&m, "device-name", &json(&format!("\"{too_short}\"")));
    assert!(
        errors.iter().any(|e| e.message.contains(".size")),
        "{errors:?}"
    );
}

#[test]
fn alias_range_constraint() {
    let m = lower(ALIASES);
    assert_ok(&m, "temperature", &json("20"));
    assert_ok(&m, "temperature", &json("85"));
    assert_ok(&m, "temperature", &json("-40"));
    assert_fails(&m, "temperature", &json("86"));
    assert_fails(&m, "temperature", &json("-41"));
}

#[test]
fn alias_bstr_base64url() {
    let m = lower(ALIASES);
    // base64url (no padding) for bytes [1,2,3]
    assert_ok(&m, "payload", &json(r#""AQID""#));
    assert_fails(&m, "payload", &json(r#""not base64url!!""#));
}

// ── enums.cddl ───────────────────────────────────────────────────────────────

const ENUMS: &str = include_str!("../../backend-buildtest/schemas/enums.cddl");

#[test]
fn enum_string_choice() {
    let m = lower(ENUMS);
    assert_ok(&m, "status", &json(r#""ok""#));
    assert_ok(&m, "status", &json(r#""warn""#));
    let errors = assert_fails(&m, "status", &json(r#""bad""#));
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("matched no variant")),
        "{errors:?}"
    );
}

#[test]
fn enum_integer_choice() {
    let m = lower(ENUMS);
    assert_ok(&m, "priority", &json("2"));
    assert_fails(&m, "priority", &json("5"));
}

// ── tagged.cddl ──────────────────────────────────────────────────────────────

const TAGGED: &str = include_str!("../../backend-buildtest/schemas/tagged.cddl");

#[test]
fn tagged_alias_json_degrades_untagged() {
    let m = lower(TAGGED);
    // JSON has no tag concept — a bare uint satisfies a tagged-uint alias.
    assert_ok(&m, "timestamp", &json("1234"));
}

#[test]
fn tagged_alias_cbor_checks_tag_number() {
    let m = lower(TAGGED);
    let good = Value::from(ciborium::Value::Tag(
        1,
        Box::new(ciborium::Value::Integer(1234.into())),
    ));
    assert_ok(&m, "timestamp", &good);

    let wrong_tag = Value::from(ciborium::Value::Tag(
        2,
        Box::new(ciborium::Value::Integer(1234.into())),
    ));
    let errors = assert_fails(&m, "timestamp", &wrong_tag);
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("expected CBOR tag 1")),
        "{errors:?}"
    );
}

/// CBOR has tags, so a tagged type requires one (dgtlrift/cddlc#87): at the
/// root, on an alias, a struct, and a member.
#[test]
fn cbor_requires_the_tag() {
    use cddlc_validate::{validate_from, Source};
    let cbor = |v: ciborium::Value| Value::from(v);
    let int = |n: u64| ciborium::Value::Integer(n.into());

    let m = lower("r = #6.1(uint)\n");
    assert!(validate_from(
        &m,
        None,
        &cbor(ciborium::Value::Tag(1, Box::new(int(5)))),
        Source::Cbor
    )
    .is_ok());
    let errors = validate_from(&m, None, &cbor(int(5)), Source::Cbor).unwrap_err();
    assert!(
        errors.iter().any(|e| e
            .message
            .contains("expected CBOR tag 1, found an untagged uint")),
        "{errors:?}"
    );
    // JSON can't carry the tag.
    assert!(validate_from(&m, None, &json("5"), Source::Json).is_ok());

    let m = lower(TAGGED);
    let untagged_struct = cbor(ciborium::Value::Map(vec![
        (ciborium::Value::Text("id".into()), int(1)),
        (
            ciborium::Value::Text("value".into()),
            ciborium::Value::Float(1.5),
        ),
    ]));
    assert!(validate_from(&m, Some("tagged-sensor"), &untagged_struct, Source::Cbor).is_err());

    let m = lower("r = { when: #6.1(uint) }\n");
    let member = |v| {
        cbor(ciborium::Value::Map(vec![(
            ciborium::Value::Text("when".into()),
            v,
        )]))
    };
    assert!(validate_from(
        &m,
        None,
        &member(ciborium::Value::Tag(1, Box::new(int(5)))),
        Source::Cbor
    )
    .is_ok());
    assert!(validate_from(&m, None, &member(int(5)), Source::Cbor).is_err());
}

#[test]
fn tagged_struct_cbor() {
    let m = lower(TAGGED);
    let cbor_struct = ciborium::Value::Tag(
        100,
        Box::new(ciborium::Value::Map(vec![
            (
                ciborium::Value::Text("id".into()),
                ciborium::Value::Integer(1.into()),
            ),
            (
                ciborium::Value::Text("value".into()),
                ciborium::Value::Float(1.5),
            ),
        ])),
    );
    assert_ok(&m, "tagged-sensor", &Value::from(cbor_struct));
}

// ── JSON / CBOR canonical-value equivalence ───────────────────────────────────

#[test]
fn json_and_cbor_validate_identically() {
    let m = lower(STRUCTS);

    let from_json = json(r#"{"id":1,"label":"a","value":1.5}"#);
    let from_cbor = Value::from(ciborium::Value::Map(vec![
        (
            ciborium::Value::Text("id".into()),
            ciborium::Value::Integer(1.into()),
        ),
        (
            ciborium::Value::Text("label".into()),
            ciborium::Value::Text("a".into()),
        ),
        (
            ciborium::Value::Text("value".into()),
            ciborium::Value::Float(1.5),
        ),
    ]));

    assert_eq!(validate(&m, Some("sensor"), &from_json).is_ok(), true);
    assert_eq!(validate(&m, Some("sensor"), &from_cbor).is_ok(), true);
}

// ── iot_sensor.cddl (end to end) ──────────────────────────────────────────────

const IOT_SENSOR: &str = include_str!("../../backend-buildtest/schemas/iot_sensor.cddl");

#[test]
fn iot_sensor_valid_message() {
    let m = lower(IOT_SENSOR);
    let doc = json(
        r#"{
        "version": 1,
        "device-id": "abcdefghijklmnop",
        "timestamp": 1234567890,
        "readings": [
            {"sensor-type": "temperature", "value": 21.5},
            {"sensor-type": "humidity", "value": 55.0, "unit": "%"}
        ]
    }"#,
    );
    assert_ok(&m, "sensor-message", &doc);
}

#[test]
fn iot_sensor_device_id_wrong_size() {
    let m = lower(IOT_SENSOR);
    let doc = json(
        r#"{
        "version": 1,
        "device-id": "short",
        "timestamp": 1234567890,
        "readings": []
    }"#,
    );
    let errors = assert_fails(&m, "sensor-message", &doc);
    assert!(
        errors.iter().any(|e| e.path_string() == "$.device-id"),
        "{errors:?}"
    );
}

#[test]
fn iot_sensor_nested_enum_failure_has_full_path() {
    let m = lower(IOT_SENSOR);
    let doc = json(
        r#"{
        "version": 1,
        "device-id": "abcdefghijklmnop",
        "timestamp": 1234567890,
        "readings": [
            {"sensor-type": "not-a-real-type", "value": 21.5}
        ]
    }"#,
    );
    let errors = assert_fails(&m, "sensor-message", &doc);
    assert!(
        errors
            .iter()
            .any(|e| e.path_string() == "$.readings[0].sensor-type"),
        "{errors:?}"
    );
}

// ── .regexp ───────────────────────────────────────────────────────────────────

#[test]
fn regexp_constraint() {
    let m = lower(r#"code = tstr .regexp "^[A-Z]{3}[0-9]{2}$""#);
    assert_ok(&m, "code", &json(r#""ABC12""#));
    assert_fails(&m, "code", &json(r#""abc12""#));
}

// ── .cbor / .cborseq embedded ──────────────────────────────────────────────────

#[test]
fn cbor_embedded_constraint() {
    let m = lower("inner = uint\nwrapper = bstr .cbor inner");

    let mut encoded = Vec::new();
    ciborium::into_writer(&ciborium::Value::Integer(42.into()), &mut encoded).unwrap();
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &encoded);

    assert_ok(&m, "wrapper", &json(&format!(r#""{b64}""#)));

    let mut bad_encoded = Vec::new();
    ciborium::into_writer(
        &ciborium::Value::Text("not a uint".into()),
        &mut bad_encoded,
    )
    .unwrap();
    let bad_b64 = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        &bad_encoded,
    );
    assert_fails(&m, "wrapper", &json(&format!(r#""{bad_b64}""#)));
}

#[test]
fn cborseq_embedded_constraint() {
    let m = lower("inner = uint\nwrapper = bstr .cborseq inner");

    let mut encoded = Vec::new();
    for n in [1u64, 2, 3] {
        ciborium::into_writer(&ciborium::Value::Integer(n.into()), &mut encoded).unwrap();
    }
    let cbor = Value::from(ciborium::Value::Bytes(encoded));
    assert_ok(&m, "wrapper", &cbor);
}

// ── lo..hi range operator (regression for the min-bound fix) ───────────────────

#[test]
fn range_operator_enforces_both_bounds() {
    let m = lower("byte = 0..255");
    assert_ok(&m, "byte", &json("0"));
    assert_ok(&m, "byte", &json("255"));
    let errors = assert_fails(&m, "byte", &json("300"));
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("above the maximum 255")),
        "{errors:?}"
    );
}

// ── Bounds on floats (dgtlrift/cddlc#360) ────────────────────────────────────

const FLOAT_BOUNDS: &str = include_str!("../../backend-buildtest/schemas/float_bounds.cddl");

#[test]
fn integer_bound_on_a_float_stays_a_float_bound() {
    let m = lower(FLOAT_BOUNDS);
    // `float32 .gt 0` holds 0.5: it isn't the integers' `>= 1`.
    assert_ok(&m, "positive-float", &json("0.5"));
    let errors = assert_fails(&m, "positive-float", &json("0.0"));
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("must be greater than 0")),
        "{errors:?}"
    );
}

#[test]
fn exclusive_float_bounds_exclude_the_bound() {
    let m = lower(FLOAT_BOUNDS);
    assert_ok(
        &m,
        "measurement",
        &json(r#"{"ratio": 0.5, "fraction": 0.5, "positive": 0.5, "half-up": 0.5, "scale": 2.0}"#),
    );
    let errors = assert_fails(
        &m,
        "measurement",
        &json(r#"{"ratio": 0.5, "fraction": 1.0, "positive": 0.0, "half-up": 0.4}"#),
    );
    let text = format!("{errors:?}");
    assert!(text.contains("must be less than 1"), "{text}");
    assert!(text.contains("must be greater than 0"), "{text}");
    assert!(text.contains("below the minimum 0.5"), "{text}");
}

// ── Literal-valued fields and union discrimination ───────────────────────────

const LITERALS: &str = r#"
record = start / end
start = { t: uint, cat: "kernel", type: "SimStart" }
end = { t: uint, cat: "kernel", type: "SimEnd", reason: "until" / "queue-empty" }
"#;

#[test]
fn literal_fields_are_enforced() {
    let m = lower(LITERALS);
    assert_ok(
        &m,
        "record",
        &json(r#"{"t":1,"cat":"kernel","type":"SimStart"}"#),
    );
    assert_ok(
        &m,
        "record",
        &json(r#"{"t":1,"cat":"kernel","type":"SimEnd","reason":"queue-empty"}"#),
    );
    assert_fails(
        &m,
        "record",
        &json(r#"{"t":1,"cat":"rx","type":"SimStart"}"#),
    );
    assert_fails(
        &m,
        "record",
        &json(r#"{"t":1,"cat":"kernel","type":"SimEnd","reason":"bogus"}"#),
    );
    assert_fails(
        &m,
        "start",
        &json(r#"{"t":1,"cat":"kernel","type":"SimEnd"}"#),
    );
}

// ── Prelude types (dgtlrift/cddlc#88) ────────────────────────────────────────

#[test]
fn prelude_types_validate_as_defined() {
    let m = lower("r = { n: number, at: tdate }\n");
    assert_ok(
        &m,
        "r",
        &json(r#"{"n": 1.5, "at": "2026-01-01T00:00:00Z"}"#),
    );
    assert_ok(&m, "r", &json(r#"{"n": 2, "at": "2026-01-01T00:00:00Z"}"#));
    assert_fails(
        &m,
        "r",
        &json(r#"{"n": "x", "at": "2026-01-01T00:00:00Z"}"#),
    );
    assert_fails(&m, "r", &json(r#"{"n": 1, "at": 5}"#));

    // A bignum that fits reaches the validator as an integer.
    let m = lower("r = biguint\n");
    assert_ok(&m, "r", &Value::from(ciborium::Value::Integer(5.into())));
    let tagged = ciborium::Value::Tag(
        2,
        Box::new(ciborium::Value::Bytes(vec![1, 0, 0, 0, 0, 0, 0, 0, 0])),
    );
    assert_ok(&m, "r", &Value::from(tagged));
}

// ── Record arrays (dgtlrift/cddlc#81) ────────────────────────────────────────

#[test]
fn records_validate_as_arrays() {
    let m = lower("r = [a: uint, b: tstr, ? c: bool]\n");
    assert_ok(&m, "r", &json(r#"[1, "x"]"#));
    assert_ok(&m, "r", &json(r#"[1, "x", true]"#));
    let errors = assert_fails(&m, "r", &json(r#"{"a": 1, "b": "x"}"#));
    assert!(
        errors[0]
            .message
            .contains("expected an array for record 'r'"),
        "{errors:?}"
    );
    let errors = assert_fails(&m, "r", &json(r#"[1]"#));
    assert!(
        errors[0].message.contains("needs 2 to 3 item(s), found 1"),
        "{errors:?}"
    );
    assert_fails(&m, "r", &json(r#"[1, "x", true, 4]"#));
    let errors = assert_fails(&m, "r", &json(r#"["x", 1]"#));
    assert_eq!(
        errors[0]
            .path
            .iter()
            .map(|p| p.to_string())
            .collect::<String>(),
        "[0]"
    );
}

// ── Tables (dgtlrift/cddlc#82) ────────────────────────────────────────────────

#[test]
fn tables_validate_each_entry() {
    let m = lower("r = { * tstr => uint }\n");
    assert_ok(&m, "r", &json(r#"{}"#));
    assert_ok(&m, "r", &json(r#"{"x": 1, "y": 2}"#));
    let errors = assert_fails(&m, "r", &json(r#"{"x": 1, "y": "two"}"#));
    assert_eq!(
        errors[0]
            .path
            .iter()
            .map(|p| p.to_string())
            .collect::<String>(),
        "{y}"
    );
    assert_fails(&m, "r", &json(r#"[1]"#));

    // `+` needs an entry; a key must have the key type (here in CBOR).
    let m = lower("r = { + uint => tstr }\n");
    assert_fails(&m, "r", &Value::from(ciborium::Value::Map(vec![])));
    let entry =
        |k: ciborium::Value| ciborium::Value::Map(vec![(k, ciborium::Value::Text("a".into()))]);
    assert_ok(
        &m,
        "r",
        &Value::from(entry(ciborium::Value::Integer(1.into()))),
    );
    let errors = assert_fails(
        &m,
        "r",
        &Value::from(entry(ciborium::Value::Text("1".into()))),
    );
    assert!(errors[0].message.contains("invalid key"), "{errors:?}");

    // A table member, with a constrained value.
    let m = lower("r = { scores: { * tstr => uint .le 100 } }\n");
    assert_ok(&m, "r", &json(r#"{"scores": {"a": 100}}"#));
    assert_fails(&m, "r", &json(r#"{"scores": {"a": 101}}"#));
}

#[test]
fn mixed_maps_validate_other_entries() {
    let m = lower("r = { id: uint, ? name: tstr, * tstr => uint }\n");
    assert_ok(&m, "r", &json(r#"{"id": 1}"#));
    assert_ok(&m, "r", &json(r#"{"id": 1, "name": "n", "x": 2, "y": 3}"#));
    // A named member keeps its own type; other entries have the value type.
    assert_fails(&m, "r", &json(r#"{"id": 1, "name": 5}"#));
    let errors = assert_fails(&m, "r", &json(r#"{"id": 1, "x": "two"}"#));
    assert_eq!(
        errors[0]
            .path
            .iter()
            .map(|p| p.to_string())
            .collect::<String>(),
        "{x}"
    );
    assert_fails(&m, "r", &json(r#"{"x": 2}"#));

    let m = lower("r = { id: uint, + tstr => uint }\n");
    assert_fails(&m, "r", &json(r#"{"id": 1}"#));
    assert_ok(&m, "r", &json(r#"{"id": 1, "x": 2}"#));
}

// ── Groups (dgtlrift/cddlc#83) ────────────────────────────────────────────────

#[test]
fn groups_validate_inlined() {
    let m = lower("r = { g, ~base, b: tstr }\ng = ( a: uint )\nbase = { c: bool }\n");
    assert_ok(&m, "r", &json(r#"{"a": 1, "c": true, "b": "x"}"#));
    assert_fails(&m, "r", &json(r#"{"c": true, "b": "x"}"#));
}

// ── Group choices (dgtlrift/cddlc#84) ────────────────────────────────────────

#[test]
fn group_choices_validate_either() {
    let m = lower("r = { a: uint // b: tstr }\n");
    assert_ok(&m, "r", &json(r#"{"a": 1}"#));
    assert_ok(&m, "r", &json(r#"{"b": "x"}"#));
    assert_fails(&m, "r", &json(r#"{"a": 1, "b": "x"}"#));
    assert_fails(&m, "r", &json(r#"{}"#));

    let m = lower("s = [ uint, tstr // tstr ]\n");
    assert_ok(&m, "s", &json(r#"[1, "x"]"#));
    assert_ok(&m, "s", &json(r#"["x"]"#));
}

// ── Enumerations (dgtlrift/cddlc#85) ─────────────────────────────────────────

#[test]
fn enumerations_validate_values() {
    let m = lower("r = &colors\ncolors = ( red: 1, green: 2 )\n");
    assert_ok(&m, "r", &json("2"));
    assert_fails(&m, "r", &json("3"));
    assert_fails(&m, "r", &json(r#"{"red": 1}"#));
}

// ── Control operators (dgtlrift/cddlc#86) ────────────────────────────────────

#[test]
fn control_operators_are_checked() {
    for (src, ok, bad) in [
        ("r = uint .within (1..5)\n", "3", "9"),
        ("r = uint .and (1..5)\n", "3", "9"),
        ("r = uint .and small\nsmall = uint .le 5\n", "5", "6"),
        ("r = uint .bits f\nf = &( a: 0, b: 1 )\n", "3", "4"),
        ("r = uint .bits &( a: 0, b: 1 )\n", "1", "4"),
        ("r = 1 .plus 2\n", "3", "4"),
        ("r = \"a\" .cat \"b\"\n", r#""ab""#, r#""a""#),
    ] {
        let m = lower(src);
        assert_ok(&m, "r", &json(ok));
        assert_fails(&m, "r", &json(bad));
    }
    // A byte string's bits: bit 9 is bit 1 of the second byte.
    let m = lower("r = bstr .bits &( a: 9 )\n");
    assert_ok(&m, "r", &Value::from(ciborium::Value::Bytes(vec![0, 2])));
    assert_fails(&m, "r", &Value::from(ciborium::Value::Bytes(vec![1])));
}

// ── RFC 9741 text encodings, .det and .feature (dgtlrift/cddlc#109) ──────────

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

/// `t` validates against `r = tstr <control> <operand>`, or fails with a message
/// containing `why`.
fn check(control: &str, ok: &[&str], bad: &[(&str, &str)]) {
    let m = lower(&format!("r = tstr {control}\n"));
    for t in ok {
        if let Err(e) = validate(&m, Some("r"), &text(t)) {
            panic!("{control}: {t:?} should validate: {e:?}");
        }
    }
    for (t, why) in bad {
        let errs = assert_fails(&m, "r", &text(t));
        let msg = format!("{errs:?}");
        assert!(msg.contains(why), "{control}: {t:?}: {msg}");
    }
}

#[test]
fn base64_controls() {
    // "foob" = 66 6f 6f 62.
    check(
        ".b64u bstr",
        &["Zm9vYg", "-_8"],
        &[
            ("Zm9vYg==", "base64url"),
            ("Zm9vYh", "base64url"),
            ("+/8", "base64url"),
        ],
    );
    // Sloppy: unused bits needn't be zero, still no padding.
    check(
        ".b64u-sloppy bstr",
        &["Zm9vYg", "Zm9vYh"],
        &[("Zm9vYg==", "base64url")],
    );
    check(
        ".b64c bstr",
        &["Zm9vYg==", "+/8="],
        &[("Zm9vYg", "base64 with padding"), ("-_8=", "base64")],
    );
    check(
        ".b64c-sloppy bstr",
        &["Zm9vYh=="],
        &[("Zm9vYh", "base64 with padding")],
    );
    // The operand's constraints apply to the bytes.
    check(".b64u (bstr .size 4)", &["Zm9vYg"], &[("Zm9v", "size")]);
}

#[test]
fn hex_base32_and_base45_controls() {
    check(
        ".hex bstr",
        &["00ff", "00FF", ""],
        &[("0", "odd"), ("0g", "hex digit")],
    );
    check(".hexlc bstr", &["00ff"], &[("00FF", "hex digit")]);
    check(".hexuc bstr", &["00FF"], &[("00ff", "hex digit")]);
    // RFC 4648 §10: "foobar".
    check(
        ".b32 bstr",
        &["MZXW6YTBOI", "MY", ""],
        &[
            ("MZXW6YTBOI======", "base32"),
            ("mzxw6ytboi", "base32"),
            ("MZ", "unused bits"),
        ],
    );
    check(
        ".h32 bstr",
        &["CPNMUOJ1E8"],
        &[("MZXW6YTBOI", "base32"), ("CPNMUOJ1E", "base32 length")],
    );
    // RFC 9285 §4.3: "AB", "Hello!!", "base-45".
    check(
        ".b45 bstr",
        &["BB8", "%69 VD92EX0", "UJCLQE7W581"],
        &[
            ("GGW", "more than two bytes"),
            ("a", "base45"),
            ("BB8A", "base45 length"),
        ],
    );
    check(".b45 (bstr .size 2)", &["BB8"], &[("UJCLQE7W581", "size")]);
}

#[test]
fn base10_and_json_controls() {
    check(
        ".base10 int",
        &["0", "42", "-7"],
        &[
            ("042", "decimal"),
            ("+1", "decimal"),
            ("-0", "decimal"),
            ("1.0", "decimal"),
            ("", "decimal"),
        ],
    );
    // RFC 9741 §2.2's example.
    check(
        ".base10 (0..9223372036854775807)",
        &["9223372036854775807"],
        &[("-1", "")],
    );
    check(".json uint", &["1"], &[("\"1\"", ""), ("{", "not JSON")]);
    let m = lower("r = tstr .json claims\nclaims = { iss: tstr, exp: uint }\n");
    assert_ok(&m, "r", &text(r#"{"iss": "me", "exp": 1}"#));
    assert_fails(&m, "r", &text(r#"{"iss": "me"}"#));
    // Not text at all.
    let errs = assert_fails(&m, "r", &json("1"));
    assert!(format!("{errs:?}").contains("text"), "{errs:?}");
}

#[test]
fn det_dedents_and_concatenates() {
    // RFC 9165 §3.
    let m = lower("r = \"  a\\n  b\\n\" .det \"    c\\n\"\n");
    assert_ok(&m, "r", &text("a\nb\nc\n"));
    assert_fails(&m, "r", &text("  a\n  b\n    c\n"));
}

#[test]
fn feature_is_the_type_it_marks() {
    let m = lower("r = { ? x: uint .feature \"extension\" }\n");
    assert_ok(&m, "r", &json(r#"{"x": 1}"#));
    assert_fails(&m, "r", &json(r#"{"x": "a"}"#));
}

// ── CBOR: undefined, float widths, duplicate keys (dgtlrift/cddlc#91) ───────

fn cbor_check(m: &IrModule, ty: &str, bytes: &[u8]) -> Result<(), String> {
    let v = cddlc_validate::cbor::decode(bytes)?;
    cddlc_validate::validate_from(m, Some(ty), &v, cddlc_validate::Source::Cbor)
        .map_err(|e| format!("{e:?}"))
}

#[test]
fn cbor_undefined_is_not_null() {
    let m = lower("u = undefined\nn = null\n");
    assert!(cbor_check(&m, "u", &[0xf7]).is_ok());
    assert!(cbor_check(&m, "u", &[0xf6])
        .unwrap_err()
        .contains("expected undefined, found null"));
    assert!(cbor_check(&m, "n", &[0xf7])
        .unwrap_err()
        .contains("found undefined"));
    // JSON has no undefined: null stands in.
    assert_ok(&m, "u", &json("null"));
}

#[test]
fn cbor_floats_have_their_width() {
    let m = lower("h = float16\ns = float32\nd = float64\nf = float\n");
    let (f16, f32, f64) = (
        &[0xf9, 0x3c, 0x00][..],
        &[0xfa, 0x3f, 0x80, 0, 0][..],
        &[0xfb, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0][..],
    );
    for (ty, ok) in [("h", f16), ("s", f32), ("d", f64)] {
        for b in [f16, f32, f64] {
            let r = cbor_check(&m, ty, b);
            assert_eq!(r.is_ok(), b == ok, "{ty} {b:02x?}: {r:?}");
        }
    }
    for b in [f16, f32, f64] {
        assert!(cbor_check(&m, "f", b).is_ok());
    }
    // 1.0 as float16 is 1.0.
    assert_eq!(
        cddlc_validate::cbor::decode(f16).unwrap(),
        Value::SizedFloat(1.0, 16)
    );
}

#[test]
fn cbor_duplicate_keys_and_trailing_bytes_are_errors() {
    use cddlc_validate::cbor::decode;
    assert!(decode(&[0xa2, 0x61, 0x61, 0x01, 0x61, 0x61, 0x02])
        .unwrap_err()
        .contains("duplicate map key \"a\""));
    assert!(decode(&[0xa2, 0x01, 0x01, 0x01, 0x02])
        .unwrap_err()
        .contains("duplicate map key 1"));
    // 1 and "1" are different keys.
    assert!(decode(&[0xa2, 0x01, 0x01, 0x61, 0x31, 0x02]).is_ok());
    assert!(decode(&[0x01, 0x00])
        .unwrap_err()
        .contains("after the data item"));
    assert!(decode(&[0x82, 0x01]).unwrap_err().contains("truncated"));
    // Indefinite lengths.
    assert_eq!(
        decode(&[0x9f, 0x01, 0xff]).unwrap(),
        Value::Array(vec![Value::Uint(1)])
    );
    assert_eq!(
        decode(&[0x7f, 0x61, 0x61, 0x61, 0x62, 0xff]).unwrap(),
        Value::Text("ab".into())
    );
    // Embedded CBOR is decoded the same way.
    let m = lower("r = bstr .cbor inner\ninner = { a: uint }\n");
    let dup = [0x47, 0xa2, 0x61, 0x61, 0x01, 0x61, 0x61, 0x02];
    assert!(cbor_check(&m, "r", &dup)
        .unwrap_err()
        .contains("duplicate map key"));
}

// ── Repeated groups in arrays (dgtlrift/cddlc#90) ─────────────────────────────

#[test]
fn array_of_repeated_group() {
    let m = lower("r = [ * ( a: uint, b: tstr ) ]\ns = [ 1*2 pair ]\npair = ( k: tstr, v: int )");
    assert_ok(&m, "r", &json("[]"));
    assert_ok(&m, "r", &json(r#"[1, "x", 2, "y"]"#));
    let errs = assert_fails(&m, "r", &json(r#"[1, "x", 2]"#));
    assert!(errs[0].message.contains("group of 2 items"), "{errs:?}");
    let errs = assert_fails(&m, "r", &json("[1, 2]"));
    assert!(errs[0].message.contains("expected tstr"), "{errs:?}");
    assert_ok(&m, "s", &json(r#"["a", -1, "b", 2]"#));
    assert_fails(&m, "s", &json("[]"));
    assert_fails(&m, "s", &json(r#"["a", 1, "b", 2, "c", 3]"#));
}
