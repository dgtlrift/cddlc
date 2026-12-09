//! `.regexp` is checked on decode (dgtlrift/cddlc#351): the whole text
//! matches the pattern, as in every other language.

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generated(schema: &str) -> String {
    let parsed = parse_cddl(schema, PathBuf::from("re.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    NodeJsBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .filter(|f| f.path.ends_with("src/re.ts") && !f.path.contains("test"))
        .map(|f| f.content)
        .collect()
}

#[test]
fn a_pattern_is_checked() {
    let s = generated(r#"rec = { code: tstr .regexp "[A-Z]{3}-[0-9]+", ? n: uint }"#);
    assert!(
        s.contains(r#"new RegExp("^(?:[A-Z]{3}-[0-9]+)$", "u").test("#),
        "{s}"
    );
    assert!(s.contains(r#"must match [A-Z]{3}-[0-9]+"#), "{s}");
}

#[test]
fn a_pattern_with_no_table_is_not_checked() {
    // A word boundary: the engine `cddlc validate` uses can't make a table of it.
    let s = generated(r#"rec = { code: tstr .regexp "\\bab\\b" }"#);
    assert!(!s.contains("must match"), "{s}");
}

#[test]
fn a_hook_is_called_instead() {
    let s = generated("; @regex-hook is_serial\nserial = tstr .regexp \"[A-Z]{3}-[0-9]+\"\nrec = { code: serial }");
    assert!(s.contains("is_serial("), "{s}");
}
