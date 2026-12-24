//! `.regexp` is checked on decode (dgtlrift/cddlc#351): the whole text
//! matches the pattern, as in every other language.

use std::path::PathBuf;

use backend_rust::RustBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generated(schema: &str) -> String {
    let parsed = parse_cddl(schema, PathBuf::from("re.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    RustBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .filter(|f| f.path.ends_with("src/lib.rs") && !f.path.contains("test"))
        .map(|f| f.content)
        .collect()
}

#[test]
fn a_pattern_is_checked() {
    let s = generated(r#"rec = { code: tstr .regexp "[A-Z]{3}-[0-9]+", ? n: uint }"#);
    assert!(s.contains(r#"static T: [u16;"#), "{s}");
    assert!(s.contains(r#"for &b in (val).as_bytes()"#), "{s}");
    assert!(s.contains(r#"constraint: must match"#), "{s}");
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

/// A `.regexp` alias's default is text its pattern matches, as decoding
/// checks it (RFC 8727's `IDtype`, dgtlrift/cddlc#437): not `""`.
#[test]
fn an_alias_defaults_to_a_match() {
    let s = generated(r#"id = text .regexp "[a-zA-Z_][a-zA-Z0-9_.-]*""#);
    assert!(s.contains(r#"Id("A".to_string())"#), "{s}");
    assert!(!s.contains("PartialEq, Default"), "{s}");
}
