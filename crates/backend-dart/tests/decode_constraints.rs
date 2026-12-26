//! Value constraints checked on decode (dgtlrift/cddlc#342): a value that
//! breaks one is a `DecodeError` with `constraint` set, at the item's path,
//! its item the one found, as in the other languages. The cases run when
//! `dart` is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "reading = { id: uint, level: uint .le 9, ? unit: tstr .size (1..3), \
                      labels: [* label], kind: \"x\", ? f: float .ge 0.5, ? m: uint .bits flags }\n\
                      flags = &(a: 0, b: 3)\n\
                      label = tstr .size 2\n\
                      small = int .lt -2\n\
                      rec = [n: int .ge 1 .le 3, b: bstr .size 2]\n\
                      hashed = bstr .bits mask\n\
                      mask = &(z: 1)\n\
                      stamp = #6.1(uint .le 5)";

fn files() -> Vec<(String, String)> {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("lims.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

fn library() -> String {
    files()
        .into_iter()
        .find(|(p, _)| p.ends_with("lib/lims.dart"))
        .expect("the library")
        .1
}

#[test]
fn a_members_constraints_are_checked_with_its_read() {
    let s = library();
    assert!(
        s.contains("(x) => _checked<int>(x, (c) => _uint(c), [(v) => (v >= 0 && v <= 9) ? null : 'value must be <= 9'])"),
        "{s}"
    );
    // Text's size is its length in UTF-8.
    assert!(
        s.contains("[(v) => utf8.encode(v).length >= 1 && utf8.encode(v).length <= 3 ? null : 'length must be >= 1 and <= 3']"),
        "{s}"
    );
    assert!(
        s.contains("_at(a, 0, (x) => _checked<int>(x, (c) => _int(c), [(v) => v >= 1 ? null : 'value must be >= 1', (v) => v <= 3 ? null : 'value must be <= 3']))"),
        "{s}"
    );
    assert!(s.contains("_bitsOk(v, const [2])"), "{s}");
}

#[test]
fn an_aliass_constraints_are_checked_where_it_is_read() {
    let s = library();
    // A member of the alias's type, in an array.
    assert!(
        s.contains("_listOf(x, (e) => _checked<String>(e, (c) => _text(c), [(v) => utf8.encode(v).length == 2 ? null : 'length must be 2']))"),
        "{s}"
    );
    // Its own decode function; under a tag, the content.
    assert!(
        s.contains("Small decodeSmall(Uint8List bytes) => _decodeAs(bytes, (v) => _checked<int>(v, (c) => _int(c), [(v) => v <= -3 ? null : 'value must be <= -3']));"),
        "{s}"
    );
    assert!(
        s.contains("_checked<int>(_untag(1, v, 'Stamp'), (c) => _uint(c), [(v) => (v >= 0 && v <= 5) ? null : 'value must be <= 5'])"),
        "{s}"
    );
}

#[test]
fn a_member_pinned_to_a_literal_keeps_its_own_check() {
    let s = library();
    // `kind: "x"` is checked once the value is made (dgtlrift/cddlc#157), not
    // in its read; another value is still a broken control (dgtlrift/cddlc#361).
    assert!(
        s.contains(
            "kind: _member(m, CborString('kind'), '.kind', 'kind', 'Reading', (x) => _text(x)),"
        ),
        "{s}"
    );
}

/// (decode call, input in hex, `path|offset|found|expected|constraint`).
const CASES: &[(&str, &str, &str)] = &[
    // {"id": 1, "level": 10, "labels": ["ab"], "kind": "x"}
    (
        "Reading.decode",
        "a462696401656c6576656c0a666c6162656c7381626162646b696e646178",
        "\\$.level|11|10|value must be <= 9|true",
    ),
    // "unit": "abcd"
    (
        "Reading.decode",
        "a562696401656c6576656c03666c6162656c7381626162646b696e64617864756e69746461626364",
        "\\$.unit|35|\"abcd\"|length must be >= 1 and <= 3|true",
    ),
    // "labels": ["ab", "c"]
    (
        "Reading.decode",
        "a462696401656c6576656c03666c6162656c73826261626163646b696e646178",
        "\\$.labels[1]|23|\"c\"|length must be 2|true",
    ),
    // "m": 4 sets a bit outside 0 and 3.
    (
        "Reading.decode",
        "a562696401656c6576656c03666c6162656c7381626162646b696e646178616d04",
        "\\$.m|32|4|constraint violated|true",
    ),
    // "kind": "y", not its literal "x": a broken control, as in the other
    // languages (dgtlrift/cddlc#361).
    (
        "Reading.decode",
        "a462696401656c6576656c03666c6162656c7381626162646b696e646179",
        "\\$.kind|28|\"y\"|'x'|true",
    ),
    ("decodeSmall", "21", "\\$|0|-2|value must be <= -3|true"),
    (
        "Rec.decode",
        "8200426162",
        "\\$[0]|1|0|value must be >= 1|true",
    ),
    (
        "Rec.decode",
        "820243616263",
        "\\$[1]|2|h'616263'|length must be 2|true",
    ),
    (
        "decodeHashed",
        "4103",
        "\\$|0|h'03'|constraint violated|true",
    ),
    // A tag's content is at the tag.
    ("decodeStamp", "c106", "\\$|0|6|value must be <= 5|true"),
    // Values that meet them: "level": 9, "m": 9.
    (
        "Reading.decode",
        "a562696401656c6576656c09666c6162656c7381626162646b696e646178616d09",
        "ok",
    ),
    ("decodeHashed", "420200", "ok"),
];

#[test]
fn a_broken_constraint_says_where_and_why() {
    if Command::new("dart")
        .arg("--version")
        .output()
        .map_or(true, |o| !o.status.success())
    {
        eprintln!("skipped: no dart");
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "cddlc-dart-decode-constraints-{}",
        std::process::id()
    ));
    for (path, content) in files() {
        let p = dir.join(&path);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(p, content).expect("write");
    }
    let pkg = dir.join("lims_cbor");
    let mut script = String::from(
        "import 'dart:typed_data';\nimport 'package:lims_cbor/lims.dart';\n\n\
         Uint8List unhex(String h) => Uint8List.fromList([for (var i = 0; i < h.length; i += 2) int.parse(h.substring(i, i + 2), radix: 16)]);\n\n\
         void main() {\n",
    );
    for (call, hex, _) in CASES {
        script.push_str(&format!(
            "  try {{\n    {call}(unhex('{hex}'));\n    print('ok');\n  }} on DecodeError catch (e) {{\n    print('${{e.path}}|${{e.offset}}|${{e.found}}|${{e.expected}}|${{e.constraint}}');\n  }}\n"
        ));
    }
    script.push_str("}\n");
    std::fs::create_dir_all(pkg.join("bin")).expect("bin");
    std::fs::write(pkg.join("bin/cases.dart"), script).expect("write script");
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
    let out = run(&["run", "bin/cases.dart"], &pkg);
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Vec<&str> = stdout.lines().collect();
    let want: Vec<String> = CASES.iter().map(|c| c.2.replace("\\$", "$")).collect();
    assert_eq!(got, want);
}
