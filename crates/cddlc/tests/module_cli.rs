//! draft-ietf-cbor-cddl-modules-07 from the command line (dgtlrift/cddlc#112):
//! `cddlc flatten`, and `--import`, `--include` and `--start` (§2.7), checked
//! against the draft's own examples.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn cddlc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(args)
        .current_dir(dir)
        // Found beside the file, or in the built-in collection.
        .env("CDDL_INCLUDE_PATH", if cfg!(windows) { ".;" } else { ".:" })
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = cddlc(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn failure(dir: &Path, args: &[&str]) -> String {
    let out = cddlc(dir, args);
    assert!(!out.status.success(), "{args:?} succeeded");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The rules of `cddl`, each as cddlc prints it, sorted: two texts with the
/// same rules, in any order and layout, give the same list.
fn rule_set(cddl: &str) -> Vec<String> {
    let m = cddlc_parser::parse_cddl(cddl, PathBuf::from("t.cddl"))
        .unwrap_or_else(|e| panic!("{e}\n{cddl}"))
        .value;
    let mut rules: Vec<String> = m
        .rules
        .iter()
        .map(|r| cddlc_parser::print::rule(&r.node))
        .collect();
    rules.sort();
    rules
}

fn flatten(src: &str) -> String {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("in.cddl"), src).unwrap();
    ok(tmp.path(), &["flatten", "in.cddl"])
}

/// §2.5's first example.
#[test]
fn import() {
    let got = flatten("start = COSE_Key\n;# import rfc9052\n");
    let want = "start = COSE_Key
COSE_Key = {
  1 => tstr / int,
  ? 2 => bstr,
  ? 3 => tstr / int,
  ? 4 => [+ tstr / int],
  ? 5 => bstr,
  * label => values,
}
label = int / tstr
values = any
";
    assert_eq!(rule_set(&got), rule_set(want));
    assert!(
        got.starts_with("start = COSE_Key\n"),
        "the root stays first"
    );
}

/// §2.5's second example.
#[test]
fn import_as() {
    let got = flatten("start = cose.COSE_Key\n;# import rfc9052 as cose\n");
    let want = "start = cose.COSE_Key
cose.COSE_Key = {
  1 => tstr / int,
  ? 2 => bstr,
  ? 3 => tstr / int,
  ? 4 => [+ tstr / int],
  ? 5 => bstr,
  * cose.label => cose.values,
}
cose.label = int / tstr
cose.values = any
";
    assert_eq!(rule_set(&got), rule_set(want));
}

/// §2.6: `include` takes exactly the rules named.
#[test]
fn include_from() {
    let got = flatten("mydata = {* label => values}\n;# include label, values from rfc9052\n");
    let want = "mydata = {* label => values}\nlabel = int / tstr\nvalues = any\n";
    assert_eq!(rule_set(&got), rule_set(want));
    let got = flatten(
        "mydata = {* label => values}\n;# include cose.label, cose.values from rfc9052 as cose\n",
    );
    let want = "mydata = {* label => values}\ncose.label = int / tstr\ncose.values = any\n";
    assert_eq!(rule_set(&got), rule_set(want));
}

const CLOSURE: &str = "cose.empty_or_serialized_map = bstr .cbor cose.header_map / bstr .size 0
cose.header_map = {
  cose.Generic_Headers,
  * cose.label => cose.values,
}
cose.Generic_Headers = (
  ? 1 => int / tstr,
  ? 2 => [+ cose.label],
  ? 3 => tstr / int,
  ? 4 => bstr,
  ? (5 => bstr // 6 => bstr),
  )
cose.label = int / tstr
cose.values = any
";

/// §2.6: `import ... from` takes the transitive closure; without the prefix,
/// with an alias too.
#[test]
fn import_from_with_closure_and_alias() {
    let got = flatten(
        "mydata = {Fritz: cose.empty_or_serialized_map}\n\
         ;# import cose.empty_or_serialized_map from rfc9052 as cose\n",
    );
    let want = format!("mydata = {{Fritz: cose.empty_or_serialized_map}}\n{CLOSURE}");
    assert_eq!(rule_set(&got), rule_set(&want));
    let got = flatten(
        "mydata = {Fritz: cose.empty_or_serialized_map}\n\
         ;# import empty_or_serialized_map from rfc9052 as cose\n",
    );
    let want = format!(
        "mydata = {{Fritz: cose.empty_or_serialized_map}}\n\
         empty_or_serialized_map = cose.empty_or_serialized_map\n{CLOSURE}"
    );
    assert_eq!(rule_set(&got), rule_set(&want));
}

/// §2.7: `-icose=rfc9052 -scose.COSE_Key`, with no file.
#[test]
fn command_line_import_and_start() {
    let tmp = tempfile::tempdir().unwrap();
    let got = ok(
        tmp.path(),
        &[
            "flatten",
            "--import",
            "cose=rfc9052",
            "--start",
            "cose.COSE_Key",
        ],
    );
    let want = "cose.COSE_Key = {
  1 => tstr / int,
  ? 2 => bstr,
  ? 3 => tstr / int,
  ? 4 => [+ tstr / int],
  ? 5 => bstr,
  * cose.label => cose.values,
}
cose.label = int / tstr
cose.values = any
";
    assert_eq!(rule_set(&got), rule_set(want));
    assert!(
        got.starts_with("cose.COSE_Key = {"),
        "the start rule is the root"
    );

    // The same with sample and generate, which need no file either.
    let sample = ok(
        tmp.path(),
        &[
            "sample",
            "--import",
            "cose=rfc9052",
            "--start",
            "cose.COSE_Key",
        ],
    );
    let v: serde_json::Value = serde_json::from_str(&sample).unwrap();
    assert!(v.get("1").is_some(), "{sample}");
    ok(
        tmp.path(),
        &[
            "generate",
            "--import",
            "cose=rfc9052",
            "--start",
            "cose.COSE_Key",
            "-l",
            "python",
            "-o",
            "out",
        ],
    );
    assert!(tmp.path().join("out").read_dir().unwrap().next().is_some());
}

#[test]
fn command_line_directives_join_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("m.cddl"), "msg = { key: COSE_Key }\n").unwrap();
    let got = ok(tmp.path(), &["flatten", "m.cddl", "--import", "rfc9052"]);
    assert!(got.starts_with("msg = "), "{got}");
    assert!(got.contains("COSE_Key = {"), "{got}");
    assert!(
        !got.contains("COSE_Sign1"),
        "only what's referred to: {got}"
    );
    let all = ok(tmp.path(), &["flatten", "m.cddl", "--include", "rfc9052"]);
    assert!(all.contains("COSE_Sign1"), "include takes every rule");
    // --start makes another rule the root.
    let got = ok(
        tmp.path(),
        &[
            "flatten", "m.cddl", "--import", "rfc9052", "--start", "COSE_Key",
        ],
    );
    assert!(got.starts_with("COSE_Key = {"), "{got}");
}

#[test]
fn command_line_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let e = failure(tmp.path(), &["flatten", "--import", "a=b=c"]);
    assert!(e.contains("--import a=b=c"), "{e}");
    let e = failure(
        tmp.path(),
        &["flatten", "--import", "rfc9052", "--start", "nothing"],
    );
    assert!(e.contains("the start rule 'nothing' isn't defined"), "{e}");
    let e = failure(tmp.path(), &["flatten", "--import", "no-such-module"]);
    assert!(e.contains("no-such-module"), "{e}");
    // No file and no directive: clap asks for an input.
    let e = failure(tmp.path(), &["flatten"]);
    assert!(e.contains("INPUT"), "{e}");
}

#[test]
fn flatten_writes_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("in.cddl"),
        "a = { b: c }\nc = uint .size 2\n",
    )
    .unwrap();
    ok(tmp.path(), &["flatten", "in.cddl", "-o", "flat.cddl"]);
    let flat = std::fs::read_to_string(tmp.path().join("flat.cddl")).unwrap();
    assert_eq!(flat, "a = {b: c}\nc = uint .size 2\n");
}

/// `$$ext /= (...)` extends the socket; it was read as a new group rule, and
/// printed as one (`$$ext = (b: int)`).
#[test]
fn a_socket_extension_in_parentheses_extends() {
    let src = "m = { $$ext }\n$$ext //= (a: int)\n$$ext /= (b: int)\n";
    let got = flatten(src);
    assert!(got.contains("$$ext //= (a: int)"), "{got}");
    assert!(got.contains("$$ext //= (b: int)"), "{got}");
    // Each adds a group choice (RFC 8610 §3.9): a map of either.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("s.cddl"), src).unwrap();
    for v in ["{\"a\": 1}", "{\"b\": 1}"] {
        std::fs::write(tmp.path().join("v.json"), v).unwrap();
        ok(
            tmp.path(),
            &["validate", "--cddl", "s.cddl", "--json", "v.json"],
        );
    }
}
