//! Published CDDL, written by others (dgtlrift/cddlc#113): the RFC collection
//! that cabo/cddlc bundles, and WebDriver BiDi as google/cddlconv uses it (see
//! `tests/corpus/README.md`). Each schema is generated in every language and
//! format; one cddlc can't take is listed with the error it gives and the issue
//! that tracks it. A listed schema that starts working fails the test, so the
//! list stays current.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "corpus/cases.rs"]
mod cases;
use cases::{Expect, CASES, INT_KEYED_OTHERS};

/// The outputs of a schema's JSON form only (dgtlrift/cddlc#117).
const JSON_ONLY: &[&str] = &["zod", "json-schema"];

const LANGS: &[&str] = &[
    "rust",
    "c",
    "cpp",
    "csharp",
    "nodejs",
    "python",
    "dart",
    "go",
    "java",
    "lua",
    "php",
    "swift",
    "zod",
    "json-schema",
];

fn corpus() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
}

/// Runs `cddlc generate` on `files`; the error output when it fails.
fn generate(files: &[PathBuf], lang: &str, format: &str, out: &Path) -> Result<(), String> {
    let res = Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(["generate", "-l", lang, "--format", format, "-o"])
        .arg(out)
        .args(files)
        .output()
        .expect("run cddlc");
    if res.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&res.stderr).into_owned())
    }
}

#[test]
fn every_corpus_file_is_listed() {
    let listed: Vec<&str> = CASES.iter().flat_map(|c| c.files.iter().copied()).collect();
    for dir in ["rfc", "webdriver-bidi"] {
        for entry in std::fs::read_dir(corpus().join(dir)).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".cddl") {
                let rel = format!("{dir}/{name}");
                assert!(listed.contains(&rel.as_str()), "{rel} has no case in CASES");
            }
        }
    }
}

#[test]
fn published_schemas() {
    let tmp = tempfile::tempdir().unwrap();
    let mut problems = Vec::new();
    for case in CASES {
        let files: Vec<PathBuf> = case.files.iter().map(|f| corpus().join(f)).collect();
        let name = case.files.join(" + ");
        match &case.expect {
            Expect::Ok => {
                for lang in LANGS {
                    for format in ["cbor", "json"] {
                        let out = tmp.path().join(format!("{}-{lang}-{format}", case.files.len()));
                        if let Err(e) = generate(&files, lang, format, &out) {
                            problems.push(format!("{name} ({lang}, {format}): {}", e.trim()));
                        }
                        let _ = std::fs::remove_dir_all(&out);
                    }
                }
            }
            Expect::IntKeyedOthers(refused) => {
                for lang in LANGS {
                    for format in ["cbor", "json"] {
                        let out = tmp.path().join(format!("{}-{lang}-{format}", case.files.len()));
                        let refusal = refused.iter().find(|(l, ..)| l == lang).filter(|_| format == "cbor");
                        if let Some((_, text, issue)) = refusal {
                            match generate(&files, lang, format, &out) {
                                Ok(()) => problems.push(format!("{name} ({lang}, {format}) now generates: see whether dgtlrift/cddlc#{issue} is done")),
                                Err(e) if e.contains(text) => {}
                                Err(e) => problems.push(format!("{name} ({lang}, {format}): expected an error containing {text:?}, got: {}", e.trim())),
                            }
                            let _ = std::fs::remove_dir_all(&out);
                            continue;
                        }
                        let held = format == "cbor" && INT_KEYED_OTHERS.contains(lang);
                        // Zod and JSON Schema describe the JSON form, whatever the format.
                        let json = format == "json" || JSON_ONLY.contains(lang);
                        let reason = if json { "dgtlrift/cddlc#136" } else { "dgtlrift/cddlc#181" };
                        match generate(&files, lang, format, &out) {
                            Ok(()) if held => {}
                            Ok(()) => problems.push(format!("{name} ({lang}, {format}) now generates: add it to INT_KEYED_OTHERS")),
                            Err(e) if held => problems.push(format!("{name} ({lang}, {format}): {}", e.trim())),
                            Err(e) if e.contains(reason) => {}
                            Err(e) => problems.push(format!("{name} ({lang}, {format}): expected a refusal naming {reason}, got: {}", e.trim())),
                        }
                        let _ = std::fs::remove_dir_all(&out);
                    }
                }
            }
            Expect::Fails(text, issue) => match generate(&files, "rust", "cbor", &tmp.path().join("x")) {
                Ok(()) => problems.push(format!(
                    "{name} now generates: mark it Ok (and see whether dgtlrift/cddlc#{issue} is done)"
                )),
                Err(e) if e.contains(text) => {}
                Err(e) => problems.push(format!(
                    "{name}: expected an error containing {text:?} (dgtlrift/cddlc#{issue}), got: {}", e.trim()
                )),
            },
        }
    }
    assert!(problems.is_empty(), "\n{}\n", problems.join("\n"));
}
