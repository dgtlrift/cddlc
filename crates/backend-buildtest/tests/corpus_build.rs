//! The published-schema corpus (`crates/cddlc/tests/corpus`), built and tested
//! in each language (dgtlrift/cddlc#143): every schema that generates, in each
//! format it generates in. `cddlc`'s corpus test checks which do; this checks
//! that what they generate builds and passes its own tests.
//!
//! Ignored by default, like the reference-schema build tests; CI runs each
//! language's in its build-tests job:
//!
//!   cargo test -p backend-buildtest --test corpus_build -- --ignored --exact --nocapture corpus_rust
//!
//! `CDDLC_BUILDTEST_SCHEMAS=rfc9052,webdriver-bidi` builds just those (names
//! as printed: the case's file stems joined with `+`).
use std::path::PathBuf;

use backend_buildtest::{
    build_c, build_cpp, build_csharp, build_dart, build_go, build_java, build_lua, build_nodejs,
    build_php, build_python, build_rust, build_schemas, build_swift, build_zod, BuildOutcome,
};
use cddlc_codegen::{Backend, CodegenOptions, Format, GeneratedFile};

#[path = "../../cddlc/tests/corpus/cases.rs"]
#[allow(dead_code)]
mod cases;
use cases::{Case, Expect, CASES, INT_KEYED_OTHERS};

/// Schemas that generate but don't build or pass their tests yet: each case's
/// name (as printed), the issue that tracks it, and the languages and formats
/// it fails in. A listed one that starts building fails the test, so the list
/// stays current.
const KNOWN_FAILURES: &[(&str, u32, &[&str])] = &[
    // Generates since `~` unwraps a tag (#435). Its rules `Etime`/`etime`,
    // `Duration`/`duration` and `Period`/`period` take one type name in each
    // language; Swift also rejects an other entry with a named member's key,
    // and Node.js's TypeScript doesn't narrow `unknown` for `~time/~duration`.
    (
        "rfc9581",
        435,
        &[
            "rust cbor",
            "cpp cbor",
            "csharp cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
            "dart cbor",
            "php cbor",
            "swift cbor",
        ],
    ),
    (
        "rfc8727",
        437,
        &[
            "rust cbor",
            "rust json",
            "c cbor",
            "c json",
            "cpp cbor",
            "cpp json",
            "csharp cbor",
            "csharp json",
            "nodejs cbor",
            "nodejs json",
            "python cbor",
            "python json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
            "dart cbor",
            "dart json",
            "php cbor",
            "php json",
            "swift json",
        ],
    ),
    (
        "rfc8990",
        438,
        &[
            "rust cbor",
            "rust json",
            "c cbor",
            "c json",
            "cpp cbor",
            "cpp json",
            "csharp cbor",
            "csharp json",
            "nodejs cbor",
            "nodejs json",
            "python cbor",
            "python json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
            "php cbor",
            "php json",
        ],
    ),
    (
        "rfc8990-cleaned",
        438,
        &[
            "rust cbor",
            "rust json",
            "c cbor",
            "c json",
            "cpp cbor",
            "cpp json",
            "csharp cbor",
            "csharp json",
            "nodejs cbor",
            "nodejs json",
            "python cbor",
            "python json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
            "php cbor",
            "php json",
        ],
    ),
    (
        "rfc9290",
        439,
        &[
            "rust cbor",
            "rust json",
            "c cbor",
            "c json",
            "nodejs cbor",
            "nodejs json",
            "python cbor",
            "python json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
        ],
    ),
    (
        "rfc9171",
        440,
        &[
            "rust cbor",
            "c cbor",
            "c json",
            "nodejs cbor",
            "nodejs json",
            "python cbor",
            "python json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
            "dart json",
        ],
    ),
    (
        "rfc9173",
        441,
        &[
            "c cbor",
            "c json",
            "nodejs cbor",
            "nodejs json",
            "python cbor",
            "python json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
        ],
    ),
    (
        "rfc8927",
        442,
        &[
            "c cbor",
            "c json",
            "nodejs cbor",
            "nodejs json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
            "dart cbor",
            "dart json",
        ],
    ),
    (
        "webdriver-bidi",
        443,
        &[
            "c cbor",
            "nodejs cbor",
            "nodejs json",
            "python cbor",
            "python json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
            "lua cbor",
            "lua json",
        ],
    ),
    (
        "rfc9393",
        444,
        &[
            "rust cbor",
            "c cbor",
            "cpp cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
            "dart cbor",
            "php cbor",
            "swift cbor",
        ],
    ),
    (
        "rfc9393-concise-swid-tag",
        444,
        &[
            "rust cbor",
            "c cbor",
            "cpp cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
            "dart cbor",
            "php cbor",
            "swift cbor",
        ],
    ),
    (
        "rfc9393+rfc9393-sign1+rfc9393-sign",
        444,
        &[
            "rust cbor",
            "c cbor",
            "cpp cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
            "dart cbor",
            "php cbor",
            "swift cbor",
        ],
    ),
    (
        "rfc9393-concise-swid-tag+rfc9393-tags",
        444,
        &[
            "rust cbor",
            "c cbor",
            "cpp cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
            "dart cbor",
            "php cbor",
            "swift cbor",
        ],
    ),
    ("rfc9393-sign1", 444, &["c cbor", "nodejs cbor", "lua cbor"]),
    (
        "rfc9052",
        445,
        &[
            "rust cbor",
            "c cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
            "dart cbor",
        ],
    ),
    (
        "rfc9053",
        445,
        &[
            "rust cbor",
            "c cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
        ],
    ),
    (
        "rfc9338",
        445,
        &[
            "rust cbor",
            "c cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
        ],
    ),
    (
        "rfc9052+rfc9528",
        445,
        &[
            "rust cbor",
            "c cbor",
            "nodejs cbor",
            "python cbor",
            "go cbor",
            "java cbor",
            "lua cbor",
            "dart cbor",
        ],
    ),
    (
        "rfc9594-error-handling",
        446,
        &[
            "nodejs cbor",
            "nodejs json",
            "python json",
            "go json",
            "java json",
            "lua cbor",
            "lua json",
            "swift json",
        ],
    ),
    (
        "rfc9597",
        447,
        &[
            "nodejs cbor",
            "nodejs json",
            "python json",
            "go json",
            "java json",
            "lua cbor",
            "lua json",
        ],
    ),
    (
        "rfc9594-sign_info-parameter",
        448,
        &[
            "rust json",
            "c cbor",
            "c json",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
        ],
    ),
    (
        "rfc9594-sign_info_entry-with-a-gene",
        448,
        &["c cbor", "go cbor", "go json", "java cbor", "java json"],
    ),
    (
        "rfc9594-example-extended-scope-aif",
        449,
        &["rust json", "c cbor"],
    ),
    (
        "rfc9594-example-extended-scope-text",
        449,
        &[
            "rust json",
            "c cbor",
            "go cbor",
            "go json",
            "java cbor",
            "java json",
        ],
    ),
    (
        "rfc9594-example-scope-text",
        449,
        &["go cbor", "go json", "java cbor", "java json"],
    ),
    (
        "rfc9360",
        450,
        &[
            "c cbor",
            "c json",
            "nodejs cbor",
            "nodejs json",
            "python json",
        ],
    ),
    (
        "rfc9115",
        451,
        &[
            "rust cbor",
            "c cbor",
            "c json",
            "nodejs cbor",
            "nodejs json",
        ],
    ),
    (
        "rfc9594-get_creds",
        452,
        &["go cbor", "go json", "java cbor", "java json"],
    ),
    (
        "rfc9526",
        453,
        &["go cbor", "go json", "java cbor", "java json"],
    ),
    (
        "rfc9165",
        454,
        &["rust cbor", "c cbor", "nodejs cbor", "nodejs json"],
    ),
    ("rfc9321", 455, &["c json", "go cbor", "go json"]),
    ("rfc9164", 456, &["c cbor", "c json", "nodejs json"]),
];

/// The issue tracking `schema`'s failure in `lang` and `format`, if it's known.
fn known_failure(schema: &str, lang: &str, format: &str) -> Option<u32> {
    let run = format!("{lang} {format}");
    KNOWN_FAILURES
        .iter()
        .find(|(n, _, runs)| *n == schema && runs.contains(&run.as_str()))
        .map(|(_, issue, _)| *issue)
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../cddlc/tests/corpus")
}

/// A case's name: its files' stems, joined with `+`.
fn case_name(case: &Case) -> String {
    case.files
        .iter()
        .map(|f| f.rsplit('/').next().unwrap().trim_end_matches(".cddl"))
        .collect::<Vec<_>>()
        .join("+")
}

/// Whether the corpus test expects `case` to generate in `lang` and `format`.
fn generates(case: &Case, lang: &str, format: &str) -> bool {
    match case.expect {
        Expect::Ok => true,
        Expect::IntKeyedOthers(refused) => {
            format == "cbor"
                && INT_KEYED_OTHERS.contains(&lang)
                && !refused.iter().any(|(l, ..)| *l == lang)
        }
        Expect::Fails(..) => false,
    }
}

fn format_name(format: Format) -> &'static str {
    match format {
        Format::Json => "json",
        _ => "cbor",
    }
}

/// Generates each case that generates in `lang` and `opts.format`, as
/// `cddlc generate` would, and builds it with `build`.
fn corpus_outcomes<F>(
    lang: &str,
    backend: &dyn Backend,
    opts: &CodegenOptions,
    build: F,
    work: &std::path::Path,
) -> Vec<BuildOutcome>
where
    F: Fn(&std::path::Path, &Vec<GeneratedFile>, &str) -> BuildOutcome,
{
    let only: Option<Vec<String>> = std::env::var("CDDLC_BUILDTEST_SCHEMAS")
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| v.split(',').map(|s| s.trim().to_owned()).collect());
    let format = format_name(opts.format);
    let mut schemas = Vec::new();
    for case in CASES {
        let name = case_name(case);
        if !generates(case, lang, format) || only.as_ref().is_some_and(|o| !o.contains(&name)) {
            continue;
        }
        let files: Vec<PathBuf> = case.files.iter().map(|f| corpus_dir().join(f)).collect();
        let generated = cddlc::load(&files, &[])
            .map_err(|e| e.to_string())
            .and_then(|l| {
                backend
                    .generate(&l.module, opts)
                    .map(|o| o.files)
                    .map_err(|e| e.to_string())
            });
        schemas.push((name, generated));
    }
    build_schemas(&schemas, build, work)
}

/// Builds the corpus in each of `formats`, and fails on any schema that fails
/// and isn't in [`KNOWN_FAILURES`], or is but now builds.
fn corpus<F>(lang: &str, backend: &dyn Backend, formats: &[Format], build: F)
where
    F: Fn(&std::path::Path, &Vec<GeneratedFile>, &str) -> BuildOutcome + Copy,
{
    let mut problems = Vec::new();
    let mut outcomes = Vec::new();
    for &format in formats {
        let fmt = format_name(format);
        eprintln!("\n=== corpus: {lang} {fmt} ===");
        let work = tempfile::Builder::new()
            .prefix(&format!("cddlc-corpus-{lang}-{fmt}-"))
            .tempdir()
            .expect("create temp dir");
        let opts = CodegenOptions {
            format,
            ..CodegenOptions::default()
        };
        for outcome in corpus_outcomes(lang, backend, &opts, build, work.path()) {
            let name = match &outcome {
                BuildOutcome::Failed { schema, .. } | BuildOutcome::CodegenError { schema, .. } => {
                    schema.clone()
                }
                BuildOutcome::Built { schema, .. } => {
                    if let Some(issue) = known_failure(schema, lang, fmt) {
                        problems.push(format!(
                            "{schema} ({lang}, {fmt}) now builds: take it out of KNOWN_FAILURES (and see whether dgtlrift/cddlc#{issue} is done)"
                        ));
                    }
                    outcomes.push(outcome);
                    continue;
                }
                _ => {
                    outcomes.push(outcome);
                    continue;
                }
            };
            if known_failure(&name, lang, fmt).is_none() {
                let detail = match &outcome {
                    BuildOutcome::Failed { stdout, stderr, .. } => failure_detail(stdout, stderr),
                    BuildOutcome::CodegenError { error, .. } => error.clone(),
                    _ => unreachable!(),
                };
                problems.push(format!("{name} ({lang}, {fmt}) fails:\n{detail}"));
            }
        }
    }
    // Skips and registry outages are judged as in the reference-schema build
    // tests (`CDDLC_REQUIRE_TOOLS`, `CDDLC_REQUIRE_REGISTRIES`).
    backend_buildtest::assert_all_ok(&outcomes);
    assert!(problems.is_empty(), "\n{}\n", problems.join("\n\n"));
}

/// What a failed build said: its first lines that look like errors (a
/// toolchain's own tests can print a lot before the summary), then the last
/// lines of each stream.
fn failure_detail(stdout: &str, stderr: &str) -> String {
    let all = format!("{stdout}\n{stderr}");
    let lines: Vec<&str> = all.lines().collect();
    let is_error = |l: &str| {
        let lower = l.to_ascii_lowercase();
        !l.ends_with("... FAILED")
            && !l.contains("test result:")
            && [
                "error",
                "panicked",
                "assert",
                "failure",
                "mismatch",
                "exception",
            ]
            .iter()
            .any(|w| lower.contains(w))
    };
    // Each error line with the line after it (a panic's message, say).
    let mut errors: Vec<&str> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if errors.len() >= 16 {
            break;
        }
        if is_error(l) {
            for m in &lines[i..(i + 2).min(lines.len())] {
                if !errors.contains(m) {
                    errors.push(m);
                }
            }
        }
    }
    let tail = |s: &str| {
        let lines: Vec<&str> = s.lines().collect();
        lines[lines.len().saturating_sub(20)..].join("\n")
    };
    format!(
        "first error lines:\n{}\n-- stdout (end) --\n{}\n-- stderr (end) --\n{}",
        errors.join("\n"),
        tail(stdout),
        tail(stderr)
    )
}

const BOTH: &[Format] = &[Format::Cbor, Format::Json];

#[test]
#[ignore]
fn corpus_rust() {
    corpus("rust", &backend_rust::RustBackend, BOTH, |d, f, n| {
        build_rust(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_c() {
    corpus("c", &backend_c::CBackend, BOTH, |d, f, n| build_c(d, f, n));
}

#[test]
#[ignore]
fn corpus_cpp() {
    corpus("cpp", &backend_cpp::CppBackend, BOTH, |d, f, n| {
        build_cpp(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_csharp() {
    corpus("csharp", &backend_csharp::CSharpBackend, BOTH, |d, f, n| {
        build_csharp(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_nodejs() {
    corpus("nodejs", &backend_nodejs::NodeJsBackend, BOTH, |d, f, n| {
        build_nodejs(d, f, n)
    });
}

/// Zod describes the JSON form only.
#[test]
#[ignore]
fn corpus_zod() {
    corpus(
        "zod",
        &backend_schema::ZodBackend,
        &[Format::Json],
        |d, f, n| build_zod(d, f, n),
    );
}

#[test]
#[ignore]
fn corpus_python() {
    corpus("python", &backend_python::PythonBackend, BOTH, |d, f, n| {
        build_python(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_go() {
    corpus("go", &backend_go::GoBackend, BOTH, |d, f, n| {
        build_go(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_java() {
    corpus("java", &backend_java::JavaBackend, BOTH, |d, f, n| {
        build_java(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_lua() {
    corpus("lua", &backend_lua::LuaBackend, BOTH, |d, f, n| {
        build_lua(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_dart() {
    corpus("dart", &backend_dart::DartBackend, BOTH, |d, f, n| {
        build_dart(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_php() {
    corpus("php", &backend_php::PhpBackend, BOTH, |d, f, n| {
        build_php(d, f, n)
    });
}

#[test]
#[ignore]
fn corpus_swift() {
    corpus("swift", &backend_swift::SwiftBackend, BOTH, |d, f, n| {
        build_swift(d, f, n)
    });
}

/// Every known failure names a case, and a language and format it generates in.
#[test]
fn known_failures_name_cases_that_generate() {
    let langs = [
        "rust", "c", "cpp", "csharp", "nodejs", "python", "go", "java", "lua", "dart", "php",
        "swift",
    ];
    for (name, issue, runs) in KNOWN_FAILURES {
        let case = CASES
            .iter()
            .find(|c| case_name(c) == *name)
            .unwrap_or_else(|| panic!("{name} (#{issue}) isn't a corpus case"));
        for run in *runs {
            let (lang, format) = run.split_once(' ').expect("\"<lang> <format>\"");
            assert!(langs.contains(&lang), "{name}: unknown language in {run:?}");
            assert!(
                generates(case, lang, format),
                "{name} doesn't generate in {run}, so it can't fail to build there"
            );
        }
    }
}
