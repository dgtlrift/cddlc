//! `.regexp` is checked on decode (dgtlrift/cddlc#351): the whole text
//! matches the pattern, as in every other language.

use std::path::PathBuf;

use backend_go::GoBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generated(schema: &str) -> String {
    let parsed = parse_cddl(schema, PathBuf::from("re.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    GoBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .filter(|f| f.path.ends_with(".go") && !f.path.contains("test"))
        .map(|f| f.content)
        .collect()
}

#[test]
fn a_pattern_is_checked() {
    let s = generated(r#"rec = { code: tstr .regexp "[A-Z]{3}-[0-9]+", ? n: uint }"#);
    assert!(s.contains(r#""regexp""#), "{s}");
    assert!(
        s.contains(r#"regexp.MustCompile("\\A(?:[A-Z]{3}-[0-9]+)\\z")"#),
        "{s}"
    );
    assert!(s.contains(r#".MatchString("#), "{s}");
}

#[test]
fn a_pattern_with_no_table_is_not_checked() {
    // A word boundary: the engine `cddlc validate` uses can't make a table of it.
    let s = generated(r#"rec = { code: tstr .regexp "\\bab\\b" }"#);
    assert!(!s.contains("must match"), "{s}");
}
