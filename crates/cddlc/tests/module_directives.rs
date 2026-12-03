//! `;# import` / `;# include` (draft-ietf-cbor-cddl-modules,
//! dgtlrift/cddlc#112): modules found beside the file, in `--include-dir`,
//! in `CDDL_INCLUDE_PATH`, and in the built-in RFC collection; `import`
//! takes only what's used, `include` everything or the rules named, and
//! `as` puts them in a namespace.

use std::path::{Path, PathBuf};
use std::process::Command;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cddlc-modules-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(d: &Path, file: &str, src: &str) -> PathBuf {
    let p = d.join(file);
    std::fs::write(&p, src).unwrap();
    p
}

/// `cddlc sample` of a type: its diagnostic notation, or the error.
fn sample(schema: &Path, ty: Option<&str>, env: &[(&str, &str)]) -> Result<String, String> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cddlc"));
    cmd.args(["sample", "--cddl"])
        .arg(schema)
        .args(["--format", "diag"]);
    if let Some(t) = ty {
        cmd.args(["--type", t]);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run cddlc");
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(stderr)
    }
}

const LIB: &str =
    "point = [x: coord, y: coord]\ncoord = int\nunused = { a: tstr }\nlabel = int / tstr\n";

#[test]
fn import_takes_only_what_is_used() {
    let d = dir("import");
    write(&d, "geo.cddl", LIB);
    let s = write(&d, "app.cddl", "shape = { at: point }\n;# import geo\n");
    assert_eq!(sample(&s, None, &[]).unwrap(), "{\"at\": [0, 0]}");
    assert!(sample(&s, Some("coord"), &[]).is_ok());
    assert!(sample(&s, Some("unused"), &[]).is_err());
}

#[test]
fn include_takes_everything_or_the_rules_named() {
    let d = dir("include");
    write(&d, "geo.cddl", LIB);
    let all = write(&d, "all.cddl", "shape = { at: point }\n;# include geo\n");
    assert!(sample(&all, Some("unused"), &[]).is_ok());
    let some = write(
        &d,
        "some.cddl",
        "s = { n: coord }\n;# include coord from geo\n",
    );
    assert_eq!(sample(&some, None, &[]).unwrap(), "{\"n\": 0}");
    assert!(sample(&some, Some("point"), &[]).is_err());
    let missing = write(&d, "missing.cddl", "s = uint\n;# include nope from geo\n");
    let err = sample(&missing, None, &[]).unwrap_err();
    assert!(err.contains("module 'geo' has no rule 'nope'"), "{err}");
}

#[test]
fn as_puts_rules_in_a_namespace() {
    let d = dir("as");
    write(&d, "geo.cddl", LIB);
    let s = write(
        &d,
        "app.cddl",
        "shape = { at: g.point }\n;# import geo as g\n",
    );
    assert_eq!(sample(&s, None, &[]).unwrap(), "{\"at\": [0, 0]}");
    // Every rule brought in has the prefix, and so do its references.
    assert!(sample(&s, Some("g.coord"), &[]).is_ok());
    assert!(sample(&s, Some("coord"), &[]).is_err());
    // Named without the prefix in `from`, a rule is there by its own name too.
    let s2 = write(
        &d,
        "app2.cddl",
        "shape = { at: point }\n;# import point from geo as g\n",
    );
    assert_eq!(sample(&s2, None, &[]).unwrap(), "{\"at\": [0, 0]}");
    assert!(sample(&s2, Some("g.point"), &[]).is_ok());
}

#[test]
fn modules_are_found_on_the_include_path() {
    let d = dir("path");
    let lib = d.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    write(&lib, "geo.cddl", LIB);
    let s = write(&d, "app.cddl", "shape = { at: point }\n;# import geo\n");
    let err = sample(&s, None, &[]).unwrap_err();
    assert!(err.contains("cannot find module 'geo'"), "{err}");
    let lib_path = lib.to_str().unwrap();
    assert!(sample(&s, None, &[("CDDL_INCLUDE_PATH", lib_path)]).is_ok());
}

#[test]
fn rfc_modules_are_built_in() {
    let d = dir("rfc");
    let s = write(&d, "app.cddl", "start = COSE_Key\n;# import rfc9052\n");
    let key = sample(&s, None, &[]).unwrap();
    assert!(key.starts_with('{'), "{key}");
    // Without the empty entry, the built-in collection isn't searched.
    let err = sample(&s, None, &[("CDDL_INCLUDE_PATH", ".")]).unwrap_err();
    assert!(err.contains("cannot find module 'rfc9052'"), "{err}");
}

#[test]
fn a_directive_is_not_documentation() {
    let d = dir("doc");
    let s = write(&d, "app.cddl", ";# import rfc9052\nstart = COSE_Key\n");
    let out = d.join("out");
    let ok = Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(["generate", "-l", "python", "-o"])
        .arg(&out)
        .arg(&s)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok);
    let py = std::fs::read_to_string(out.join("app-cbor/src/app.py")).unwrap();
    assert!(!py.contains("import rfc9052"), "{py}");
}
