//! A choice's kinds are Dart string literals, whose `$` is escaped: RFC
//! 9393's `one-or-more<$role>` has the alternative `$role`, not an
//! interpolated `role` (dgtlrift/cddlc#444).

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_dollar_in_a_kind_is_escaped() {
    let g = generate("x = \"c$d\" / \"e\"\n");
    assert!(g.contains(r#"X._("c\$d")"#), "{g}");
    assert!(!g.contains(r#""c$d""#), "{g}");
}

#[test]
fn a_socket_alternative_is_escaped() {
    let g = generate(
        "entity = { role: one-or-more<$role> }\none-or-more<T> = T / [2* T]\n$role /= 1\n$role /= 2\n",
    );
    assert!(!g.contains(r#""$role""#), "{g}");
    assert!(g.contains(r#""\$role""#), "{g}");
}
