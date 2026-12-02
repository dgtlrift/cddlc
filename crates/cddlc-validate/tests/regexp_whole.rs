//! `.regexp` matches the whole text (RFC 8610 §3.8.3, dgtlrift/cddlc#257):
//! `tstr .regexp "[a-z]+"` doesn't accept "a1b". Samples, plain and random,
//! are built from the pattern, so they match it.

use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::sample::{sample, to_diag, SampleOptions};
use cddlc_validate::{validate, validate_from, Source, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn text(s: &str) -> Value {
    Value::Text(s.to_owned())
}

#[test]
fn the_whole_text_must_match() {
    let m = lower(r#"name = tstr .regexp "[a-z]+""#);
    assert!(validate(&m, Some("name"), &text("abc")).is_ok());
    for bad in ["a1b", "1abc", "abc1", "", "ABC"] {
        assert!(
            validate(&m, Some("name"), &text(bad)).is_err(),
            "{bad:?} was accepted"
        );
    }
}

#[test]
fn an_alternation_must_match_as_a_whole() {
    // Unanchored, `a|bc` would accept "ac" by its first branch.
    let m = lower(r#"t = tstr .regexp "a|bc""#);
    assert!(validate(&m, Some("t"), &text("a")).is_ok());
    assert!(validate(&m, Some("t"), &text("bc")).is_ok());
    assert!(validate(&m, Some("t"), &text("ac")).is_err());
    assert!(validate(&m, Some("t"), &text("abc")).is_err());
}

#[test]
fn explicit_anchors_still_work() {
    let m = lower(r#"t = tstr .regexp "^[0-9]{2}$""#);
    assert!(validate(&m, Some("t"), &text("42")).is_ok());
    assert!(validate(&m, Some("t"), &text("421")).is_err());
}

const SCHEMA: &str = r#"r = {
    id: tstr .regexp "[a-z]+",
    phone: tstr .regexp "\\d{3}-\\d{4}",
    tag: tstr .regexp "(foo|bar)[0-9]?",
    short: tstr .regexp "[a-z]+" .size (2..4),
    other: tstr .regexp "[^a-z]{2}",
    word: tstr .regexp "\\w+",
}"#;

fn sample_of(m: &IrModule, seed: Option<u64>) -> Value {
    sample(
        m,
        Some("r"),
        SampleOptions {
            minimal: false,
            seed,
        },
    )
    .expect("sample")
}

#[test]
fn a_plain_sample_matches() {
    let m = lower(SCHEMA);
    let v = sample_of(&m, None);
    if let Err(e) = validate_from(&m, Some("r"), &v, Source::Cbor) {
        panic!("{} doesn't validate: {e:?}", to_diag(&v));
    }
    // The same every time.
    assert_eq!(to_diag(&v), to_diag(&sample_of(&m, None)));
}

#[test]
fn random_samples_match_and_vary() {
    let m = lower(SCHEMA);
    let mut ids = std::collections::HashSet::new();
    for seed in 0..200 {
        let v = sample_of(&m, Some(seed));
        if let Err(e) = validate_from(&m, Some("r"), &v, Source::Cbor) {
            panic!("seed {seed}: {} doesn't validate: {e:?}", to_diag(&v));
        }
        ids.insert(to_diag(&v));
    }
    assert!(ids.len() > 150, "only {} distinct values", ids.len());
}

#[test]
fn random_samples_use_ascii_where_the_class_has_it() {
    // `\d` and `\w` take more than ASCII in some engines than in others
    // (C++'s std::regex); a sample keeps to ASCII so they all agree.
    let m = lower(SCHEMA);
    for seed in 0..100 {
        let d = to_diag(&sample_of(&m, Some(seed)));
        assert!(d.is_ascii(), "seed {seed}: {d}");
    }
}
