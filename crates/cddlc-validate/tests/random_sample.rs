//! Random samples (dgtlrift/cddlc#281): from a seed, any alternative of a
//! choice, optional members there or not, repeat counts past the minimum, and
//! numbers and text at their edges; the same seed gives the same value, and
//! the values validate.

use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::sample::{sample, to_cbor, to_diag, SampleOptions};
use cddlc_validate::{validate_from, Source, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn random(m: &IrModule, ty: &str, seed: u64) -> Value {
    sample(
        m,
        Some(ty),
        SampleOptions {
            minimal: false,
            seed: Some(seed),
        },
    )
    .expect("sample")
}

const SCHEMA: &str = "step = { id: uint .le 1000, ok: bool / result, ? note: tstr .size (1..8), tags: [* tstr], n: int / float32 }\n\
                      result = [code: int, text: tstr]";

#[test]
fn the_same_seed_gives_the_same_value() {
    let m = lower(SCHEMA);
    for seed in 0..20 {
        assert_eq!(
            to_cbor(&random(&m, "step", seed)),
            to_cbor(&random(&m, "step", seed))
        );
    }
}

#[test]
fn values_vary_and_validate() {
    let m = lower(SCHEMA);
    let (mut bools, mut results, mut notes, mut no_notes) = (0, 0, 0, 0);
    for seed in 0..200 {
        let v = random(&m, "step", seed);
        if let Err(e) = validate_from(&m, Some("step"), &v, Source::Cbor) {
            panic!("seed {seed}: {} doesn't validate: {e:?}", to_diag(&v));
        }
        let d = to_diag(&v);
        if d.contains("\"ok\": true") || d.contains("\"ok\": false") {
            bools += 1;
        }
        if d.contains("\"ok\": [") {
            results += 1;
        }
        if d.contains("\"note\"") {
            notes += 1;
        } else {
            no_notes += 1;
        }
    }
    assert!(
        bools > 0 && results > 0,
        "both alternatives: {bools} bools, {results} results"
    );
    assert!(
        notes > 0 && no_notes > 0,
        "optional there and not: {notes}, {no_notes}"
    );
}

/// Every build-test schema's types: each random value validates.
#[test]
fn reference_schemas_sample_valid_values() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../backend-buildtest/schemas");
    for entry in std::fs::read_dir(&dir).expect("schemas") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("cddl") {
            continue;
        }
        let src = std::fs::read_to_string(&path).expect("read");
        let parsed = cddlc_parser::parse_cddl(&src, path.clone()).expect("parse");
        let m = cddlc_ir::lower(&parsed.value, 16, 64)
            .expect("lower")
            .module;
        for name in m.types.keys() {
            for seed in 0..25 {
                let Ok(v) = sample(
                    &m,
                    Some(name),
                    SampleOptions {
                        minimal: false,
                        seed: Some(seed),
                    },
                ) else {
                    continue;
                };
                // A `.regexp` isn't solved: such a value may not validate, and
                // `cddlc sample --count` leaves it out.
                if src.contains(".regexp") {
                    continue;
                }
                if let Err(e) = validate_from(&m, Some(name), &v, Source::Cbor) {
                    panic!(
                        "{}: '{name}' seed {seed}: {} doesn't validate: {e:?}",
                        path.display(),
                        to_diag(&v)
                    );
                }
            }
        }
    }
}

/// A table's keys are distinct: a map with a key twice isn't valid CBOR.
#[test]
fn table_keys_are_distinct() {
    let m = lower("labels = { * tstr => uint }");
    for seed in 0..300 {
        if let Value::Map(entries) = random(&m, "labels", seed) {
            for (i, (k, _)) in entries.iter().enumerate() {
                assert!(
                    !entries[..i].iter().any(|(e, _)| e == k),
                    "seed {seed}: {k:?} twice"
                );
            }
        }
    }
}

/// A float16's random values are ones a half holds exactly, so they come
/// back the same through any encoder.
#[test]
fn float16_values_are_exact_halves() {
    let m = lower("h = float16");
    for seed in 0..500 {
        let x = match random(&m, "h", seed) {
            Value::SizedFloat(x, 16) => x,
            other => panic!("{other:?}"),
        };
        if x.is_finite() && x != 0.0 {
            let scaled = x.abs() * 16.0;
            let edge = [65504.0, 6.103515625e-5, 1.5, 2.25].contains(&x.abs());
            assert!(
                edge || (scaled.fract() == 0.0 && scaled < 2048.0),
                "seed {seed}: {x}"
            );
        }
    }
}
