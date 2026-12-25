//! One Cargo feature per backend (dgtlrift/cddlc#333): a language whose
//! feature is off is a clear error, naming the feature.
//! Run with only some: cargo test -p cddlc --no-default-features --features rust --test features

use cddlc::{CodegenOptions, Language};

const SRC: &str = "reading = { id: uint, temp: float }\n";

fn module() -> cddlc::IrModule {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("sensor.cddl");
    std::fs::write(&p, SRC).unwrap();
    cddlc::load(&[&p], &[]).unwrap().module
}

fn generate(lang: Language) -> Result<Vec<cddlc::GeneratedFile>, cddlc::Error> {
    cddlc::generate(
        &module(),
        &CodegenOptions {
            lang,
            ..CodegenOptions::default()
        },
    )
}

#[test]
fn each_language_names_its_feature() {
    assert_eq!(cddlc::feature(Language::Rust), "rust");
    assert_eq!(cddlc::feature(Language::NodeJs), "nodejs");
    assert_eq!(cddlc::feature(Language::CSharp), "csharp");
    assert_eq!(cddlc::feature(Language::Zod), "schema");
    assert_eq!(cddlc::feature(Language::JsonSchema), "schema");
}

#[cfg(feature = "rust")]
#[test]
fn a_language_whose_feature_is_on_generates() {
    assert!(!generate(Language::Rust).unwrap().is_empty());
}

#[cfg(not(feature = "nodejs"))]
#[test]
fn a_language_whose_feature_is_off_says_which_feature() {
    let e = generate(Language::NodeJs).unwrap_err().to_string();
    assert!(e.contains("built without the `nodejs` feature"), "{e}");
}
