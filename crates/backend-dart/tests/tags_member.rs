//! A member named `tags` (dgtlrift/cddlc#344): the encoder's parameter, the
//! CBOR tags to put in front of the value, is `tags$`, which no member can be
//! named (field names drop `$`). The library is analyzed when `dart` is
//! installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "r = { tags: [* tstr] }\n\
                      t = #6.40([tags: uint, n: int])\n\
                      c = uint / tstr / r";

fn files() -> Vec<(String, String)> {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("tm.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

#[test]
fn the_member_and_the_parameter_differ() {
    let s = files()
        .into_iter()
        .find(|(p, _)| p.ends_with("lib/tm.dart"))
        .expect("the library")
        .1;
    assert!(
        s.contains("CborValue _toCborValue([List<int> tags$ = const []]) {"),
        "{s}"
    );
    assert!(
        s.contains(
            "CborString('tags'): CborList(tags.map<CborValue>((e) => CborString(e)).toList()),"
        ),
        "{s}"
    );
    assert!(s.contains("}, tags: tags$);"), "{s}");
    assert!(
        s.contains("return CborList(items, tags: [...tags$, 40]);"),
        "{s}"
    );
    assert!(!s.contains("List<int> tags ="), "{s}");
}

#[test]
fn the_library_analyzes_clean() {
    if Command::new("dart")
        .arg("--version")
        .output()
        .map_or(true, |o| !o.status.success())
    {
        eprintln!("skipped: no dart");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cddlc-dart-tags-member-{}", std::process::id()));
    for (path, content) in files() {
        let p = dir.join(&path);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(p, content).expect("write");
    }
    let pkg = dir.join("tm_cbor");
    let run = |args: &[&str], at: &Path| {
        Command::new("dart")
            .args(args)
            .current_dir(at)
            .output()
            .expect("dart")
    };
    let mut get = run(&["pub", "get", "--offline"], &pkg);
    if !get.status.success() {
        get = run(&["pub", "get"], &pkg);
    }
    if !get.status.success() {
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!(
            "skipped: dart pub get failed\n{}",
            String::from_utf8_lossy(&get.stderr)
        );
        return;
    }
    let out = run(&["analyze", "--no-fatal-warnings", "lib"], &pkg);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
