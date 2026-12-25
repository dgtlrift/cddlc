//! `cddlc flatten` keeps a schema's meaning (dgtlrift/cddlc#112): for every
//! reference and published schema that generates, the flattened schema's
//! samples are the original's, seed for seed.

use std::path::{Path, PathBuf};
use std::process::Command;

fn run(args: &[&str], dir: &Path) -> Option<Vec<u8>> {
    let out = Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(args)
        .current_dir(dir)
        .env("CDDL_INCLUDE_PATH", if cfg!(windows) { ".;" } else { ".:" })
        .output()
        .unwrap();
    out.status.success().then_some(out.stdout)
}

#[test]
fn flattened_schemas_sample_the_same() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in [
        "backend-buildtest/schemas",
        "cddlc/tests/corpus/rfc",
        "cddlc/tests/corpus/webdriver-bidi",
    ] {
        for e in std::fs::read_dir(root.join(dir)).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "cddl") {
                files.push(p.canonicalize().unwrap());
            }
        }
    }
    files.sort();
    let tmp = tempfile::tempdir().unwrap();
    let flat = tmp.path().join("flat.cddl");
    let (mut compared, mut problems) = (0, Vec::new());
    for f in &files {
        let dir = f.parent().unwrap();
        let fs = f.to_str().unwrap();
        // Schemas that don't sample on their own (a pair, a gap) are the
        // corpus test's business.
        if run(&["sample", "--cddl", fs], dir).is_none() {
            continue;
        }
        let Some(text) = run(&["flatten", fs], dir) else {
            problems.push(format!("{}: flatten failed", f.display()));
            continue;
        };
        std::fs::write(&flat, &text).unwrap();
        let flat_s = flat.to_str().unwrap();
        for seed in ["1", "2", "3"] {
            let a = run(
                &["sample", "--cddl", fs, "--seed", seed, "--format", "diag"],
                dir,
            );
            let b = run(
                &[
                    "sample", "--cddl", flat_s, "--seed", seed, "--format", "diag",
                ],
                tmp.path(),
            );
            if a != b {
                problems.push(format!(
                    "{} (seed {seed}): {:?} vs {:?}",
                    f.display(),
                    a.map(|v| String::from_utf8_lossy(&v).into_owned()),
                    b.map(|v| String::from_utf8_lossy(&v).into_owned())
                ));
                break;
            }
        }
        compared += 1;
    }
    assert!(compared > 50, "{compared}");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
