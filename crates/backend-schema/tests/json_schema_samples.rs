//! The JSON Schema output (dgtlrift/cddlc#117) holds the values cddlc
//! itself holds: for every type of every reference and published schema
//! cddlc lowers, random sample
//! values (`cddlc sample --seed`) that `cddlc validate` accepts are valid
//! against the generated schema too, checked with the `jsonschema` crate.

use std::path::PathBuf;

use backend_schema::JsonSchemaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::{IrModule, TypeDef};
use cddlc_validate::sample::{sample, to_json_text, SampleOptions};
use cddlc_validate::{validate_from, Source, Value};

/// The reference schemas, and the published ones (RFCs, WebDriver BiDi).
fn schemas() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut out: Vec<PathBuf> = [
        "../backend-buildtest/schemas",
        "../cddlc-cli/tests/corpus/rfc",
        "../cddlc-cli/tests/corpus/webdriver-bidi",
    ]
    .iter()
    .flat_map(|d| std::fs::read_dir(root.join(d)).unwrap())
    .map(|e| e.unwrap().path())
    .filter(|p| p.extension().is_some_and(|e| e == "cddl"))
    .collect();
    out.sort();
    out
}

/// The schema lowered, unless cddlc can't (a published schema that needs
/// another file, or a construct cddlc doesn't support).
fn lower(path: &PathBuf) -> Option<IrModule> {
    let src = std::fs::read_to_string(path).unwrap();
    let parsed = cddlc_parser::parse_cddl(&src, path.clone()).ok()?;
    cddlc_ir::lower(&parsed.value, 16, 64)
        .ok()
        .map(|r| r.module)
}

/// Whether a value has a float JSON can't hold (NaN, infinity).
fn has_non_finite(v: &Value) -> bool {
    match v {
        Value::Float(x) | Value::SizedFloat(x, _) => !x.is_finite(),
        Value::Array(items) => items.iter().any(has_non_finite),
        Value::Map(entries) => entries
            .iter()
            .any(|(k, x)| has_non_finite(k) || has_non_finite(x)),
        Value::Tag(_, inner) => has_non_finite(inner),
        _ => false,
    }
}

#[test]
fn every_sample_is_valid_against_the_schema() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for path in schemas() {
        let Some(module) = lower(&path) else { continue };
        let Ok(out) = JsonSchemaBackend.generate(&module, &CodegenOptions::default()) else {
            // A map with integer-keyed other entries has no JSON form.
            continue;
        };
        let doc: serde_json::Value = serde_json::from_str(&out.files[0].content).expect("JSON");
        for (name, def) in &module.types {
            let schema = serde_json::json!({
                "$ref": format!("#/$defs/{name}"),
                "$defs": doc["$defs"].clone(),
            });
            let validator = jsonschema::validator_for(&schema)
                .unwrap_or_else(|e| panic!("{}: {name}: {e}", path.display()));
            for seed in std::iter::once(None).chain((0..25).map(Some)) {
                let Ok(v) = sample(
                    &module,
                    Some(name),
                    SampleOptions {
                        minimal: false,
                        seed,
                    },
                ) else {
                    continue;
                };
                if has_non_finite(&v)
                    || validate_from(&module, Some(name), &v, Source::Cbor).is_err()
                {
                    continue;
                }
                let instance: serde_json::Value = serde_json::from_str(&to_json_text(&v)).unwrap();
                checked += 1;
                if !validator.is_valid(&instance) {
                    let why: Vec<String> = validator
                        .iter_errors(&instance)
                        .map(|e| e.to_string())
                        .take(3)
                        .collect();
                    failures.push(format!(
                        "{} {name} seed {seed:?}: {instance}\n    {}",
                        path.file_name().unwrap().to_string_lossy(),
                        why.join("\n    ")
                    ));
                }
            }
            // A map, record, array or table isn't text.
            if matches!(
                def,
                TypeDef::Struct(_) | TypeDef::Array(_) | TypeDef::Map(_)
            ) {
                assert!(
                    !validator.is_valid(&serde_json::json!("not a value")),
                    "{} {name} took a string",
                    path.display()
                );
            }
        }
    }
    eprintln!("{checked} sample values valid against their JSON Schema");
    assert!(checked > 1000, "only {checked} values checked");
    assert!(
        failures.is_empty(),
        "{} of {checked}:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
