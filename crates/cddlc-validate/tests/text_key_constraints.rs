//! Several text-keyed members with computed keys (dgtlrift/cddlc#136): an
//! entry goes to the first whose key's `.regexp` and `.size` it meets, and
//! samples give each member keys it takes.

use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::sample::{sample, SampleOptions};
use cddlc_validate::{validate_from, Source, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

const HEADERS: &str = r#"
headers = {
  version: uint
  * extension-key => tstr
  + (tstr .size 3) => bool
  + tstr => int
}
extension-key = tstr .regexp "x-[a-z]+"
"#;

fn json(src: &str) -> Value {
    Value::from(serde_json::from_str::<serde_json::Value>(src).expect("json"))
}

fn ok(m: &IrModule, src: &str) -> bool {
    validate_from(m, Some("headers"), &json(src), Source::Json).is_ok()
}

#[test]
fn a_key_goes_to_the_first_member_whose_constraints_it_meets() {
    let m = lower(HEADERS);
    assert!(ok(
        &m,
        r#"{"version": 1, "x-ab": "t", "abc": true, "other": 2}"#
    ));
    // `x-ab`'s value must be text, as the first member's: it doesn't fall
    // through to a later member by its value.
    assert!(!ok(
        &m,
        r#"{"version": 1, "x-ab": 5, "abc": true, "other": 2}"#
    ));
    // `abc` breaks the regexp, so it's the `.size 3` member's: a bool.
    assert!(!ok(&m, r#"{"version": 1, "abc": 7, "other": 2}"#));
    // With no 3-byte key, the `.size 3` member has none of its one entry.
    assert!(!ok(&m, r#"{"version": 1, "x-ab": "t", "other": 2}"#));
}

#[test]
fn samples_validate() {
    let m = lower(HEADERS);
    for seed in 0..40 {
        let v = sample(
            &m,
            Some("headers"),
            SampleOptions {
                minimal: false,
                seed: Some(seed),
            },
        )
        .expect("sample");
        let r = validate_from(&m, Some("headers"), &v, Source::Json);
        assert!(r.is_ok(), "seed {seed}: {r:?}");
    }
    let v = sample(&m, Some("headers"), SampleOptions::default()).expect("sample");
    assert!(validate_from(&m, Some("headers"), &v, Source::Json).is_ok());
}
