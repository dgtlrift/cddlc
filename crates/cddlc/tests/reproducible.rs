//! `CDDLC_REPRODUCIBLE` (dgtlrift/cddlc#217): the header names no commit, branch
//! or remote, so two builds of the same release write the same bytes.

use std::path::Path;
use std::process::Command;

fn generate(dir: &Path, out: &str, reproducible: Option<&str>) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cddlc"));
    cmd.args(["generate", "t.cddl", "-l", "rust", "--interop", "-o", out])
        .current_dir(dir)
        .env_remove("CDDLC_REPRODUCIBLE");
    if let Some(v) = reproducible {
        cmd.env("CDDLC_REPRODUCIBLE", v);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn read(dir: &Path, path: &str) -> String {
    String::from_utf8_lossy(&std::fs::read(dir.join(path)).unwrap()).into_owned()
}

#[test]
fn placeholders_for_the_build_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("t.cddl"), "point = [x: int, y: int]\n").unwrap();
    generate(tmp.path(), "on", Some("1"));
    generate(tmp.path(), "zero", Some("0"));
    generate(tmp.path(), "off", None);

    let lib = read(tmp.path(), "on/t-cbor/src/lib.rs");
    assert!(
        lib.contains(" (<commit>)\n// branch <branch>, <remote>\n"),
        "{lib}"
    );
    assert!(lib.contains("// source t.cddl (sha256 "), "{lib}");
    // The vectors carry the header too, inside the CBOR.
    let vectors = read(tmp.path(), "on/t-interop/vectors.cbor");
    assert!(vectors.contains("branch <branch>, <remote>"));

    for off in ["zero", "off"] {
        let lib = read(tmp.path(), &format!("{off}/t-cbor/src/lib.rs"));
        assert!(!lib.contains("<commit>"), "{off}: {lib}");
    }
}
