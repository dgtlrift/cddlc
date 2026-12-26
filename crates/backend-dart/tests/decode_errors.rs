//! Decode errors that say where and why (dgtlrift/cddlc#164): a failed decode
//! throws `DecodeError`, with the path from the root to the item that failed,
//! its byte offset, the item found and what was expected, as the other
//! languages' libraries do. The cases run when `dart` is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "readings = [* reading]\n\
                      reading = { id: uint, ? unit: tstr, level: uint }\n\
                      stamp = #6.1(uint)\n\
                      pairs = [* (a: int, b: tstr)]\n\
                      when = { at: int / float }\n\
                      answer = #6.9(42)\n\
                      limit = uint .le 10\n\
                      big = uint .ge 9223372036854775808";

fn files() -> Vec<(String, String)> {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("errs.cddl")).expect("parse");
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
        .find(|(p, _)| p.ends_with("lib/errs.dart"))
        .expect("the library")
        .1
}

#[test]
fn reads_are_checked_and_stepped() {
    let s = library();
    assert!(
        s.contains("class DecodeError extends ArgumentError {"),
        "{s}"
    );
    assert!(
        s.contains("static Reading decode(Uint8List bytes) => _decodeAs(bytes, (v) => Reading._fromCborMap(_map(v)));"),
        "{s}"
    );
    assert!(
        s.contains("id: _member(m, CborString('id'), '.id', 'id', 'Reading', (x) => _uint(x)),"),
        "{s}"
    );
    assert!(s.contains("_unknown(m, k, 'Reading')"), "{s}");
    // A typedef has functions to decode and encode with.
    assert!(s.contains("Readings decodeReadings(Uint8List bytes) => _decodeAs(bytes, (v) => _listOf(v, (e) => Reading._fromCborMap(_map(e))));"), "{s}");
    assert!(s.contains("Uint8List encodeStamp(Stamp value)"), "{s}");
    // A repeated group's member is its index in the array.
    assert!(
        s.contains("_flatOf(v, 2, (g) => PairsEntry._fromCborList(_list(g)))"),
        "{s}"
    );
    // An inline choice is checked.
    assert!(
        s.contains("_choice(x, (v) => (v is CborInt || v is CborFloat))"),
        "{s}"
    );
}

/// (decode call, input in hex, `path|offset|found|expected`).
const CASES: &[(&str, &str, &str)] = &[
    (
        "decodeReadings",
        "82a262696401656c6576656c01a26269646178656c6576656c01",
        "\\$[1].id|17|\"x\"|an unsigned integer",
    ),
    (
        "decodeReadings",
        "81a1656c6576656c01",
        "\\$[0]|1|map(1)|member 'id' (Reading)",
    ),
    (
        "Reading.decode",
        "a362696401656c6576656c01627a7af5",
        "\\$.zz|15|true|no other members (Reading)",
    ),
    (
        "Reading.decode",
        "a2626964fb434aa535d3d0c000656c6576656c01",
        "\\$.id|4|1.5e+16|an unsigned integer",
    ),
    // A tag's content is at the tag; a wrong tag is the whole item.
    ("decodeStamp", "c16178", "\\$|0|\"x\"|an unsigned integer"),
    ("decodeStamp", "c201", "\\$|0|2(1)|tag 1"),
    // An integer keeps its tag: package:cbor drops it, the runtime puts it
    // back (dgtlrift/cddlc#502).
    ("decodeAnswer", "c9182a", "decoded c9182a"),
    ("decodeAnswer", "c8182a", "\\$|0|8(42)|tag 9"),
    ("decodeAnswer", "c9182b", "\\$|0|43|must equal 42"),
    // A uint past 2^63 - 1 is held as its bit pattern and compared unsigned
    // (dgtlrift/cddlc#499): 2^64 - 1 isn't at most 10, and is at least 2^63.
    (
        "decodeStamp",
        "c11bffffffffffffffff",
        "decoded c11bffffffffffffffff",
    ),
    (
        "decodeLimit",
        "1bffffffffffffffff",
        "\\$|0|18446744073709551615|value must be <= 10",
    ),
    (
        "decodeBig",
        "1bffffffffffffffff",
        "decoded 1bffffffffffffffff",
    ),
    (
        "decodeBig",
        "1b7fffffffffffffff",
        "\\$|0|9223372036854775807|value must be >= 9223372036854775808",
    ),
    // A repeated group's members are the array's items.
    ("decodePairs", "840161610203", "\\$[3]|5|3|text"),
    (
        "Reading.decode",
        "a262696401656c6576656c0100",
        "\\$|12|0|the end of the input",
    ),
    ("Reading.decode", "a2626964", "\\$|-|-|well-formed CBOR"),
    (
        "When.decode",
        "a16261746178",
        "\\$.at|4|\"x\"|one of the alternatives",
    ),
];

#[test]
fn failures_say_where_and_why() {
    if Command::new("dart")
        .arg("--version")
        .output()
        .map_or(true, |o| !o.status.success())
    {
        eprintln!("skipped: no dart");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cddlc-dart-decode-errors-{}", std::process::id()));
    for (path, content) in files() {
        let p = dir.join(&path);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(p, content).expect("write");
    }
    let pkg = dir.join("errs_cbor");
    let mut script = String::from(
        "import 'dart:typed_data';\nimport 'package:errs_cbor/errs.dart';\n\n\
         Uint8List unhex(String h) => Uint8List.fromList([for (var i = 0; i < h.length; i += 2) int.parse(h.substring(i, i + 2), radix: 16)]);\n\n\
         void main() {\n",
    );
    for (call, hex, _) in CASES {
        script.push_str(&format!(
            "  try {{\n    {call}(unhex('{hex}'));\n    print('decoded {hex}');\n  }} on DecodeError catch (e) {{\n    final found = e.expected == 'well-formed CBOR' ? '-' : e.found ?? '-';\n    print('${{e.path}}|${{e.offset ?? '-'}}|$found|${{e.expected}}');\n  }}\n"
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
