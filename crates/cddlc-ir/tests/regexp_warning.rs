//! A `.regexp` without a `@regex-hook` is checked by generated code on its
//! table (dgtlrift/cddlc#351); lowering warns only about a pattern nothing
//! will check, one cddlc can't make a table of.

use std::path::PathBuf;

use cddlc_ir::{lower, IrWarningKind};
use cddlc_parser::parse_cddl;

fn warnings(src: &str) -> Vec<IrWarningKind> {
    let parsed = parse_cddl(src, PathBuf::from("re.cddl")).expect("parse");
    lower(&parsed.value, 16, 64)
        .expect("lower")
        .warnings
        .into_iter()
        .map(|w| w.kind)
        .collect()
}

#[test]
fn a_pattern_with_a_table_needs_no_hook() {
    assert!(warnings(r#"serial = tstr .regexp "[A-Z]{3}-[0-9]+""#).is_empty());
}

#[test]
fn a_pattern_with_no_table_and_no_hook_is_warned_about() {
    // A word boundary.
    let w = warnings(r#"word = tstr .regexp "\\bab\\b""#);
    assert!(
        matches!(w.as_slice(), [IrWarningKind::NoRegexHook]),
        "{w:?}"
    );
}

#[test]
fn a_hook_checks_any_pattern() {
    let w = warnings("; @regex-hook is_word\nword = tstr .regexp \"\\\\bab\\\\b\"");
    assert!(w.is_empty(), "{w:?}");
}
