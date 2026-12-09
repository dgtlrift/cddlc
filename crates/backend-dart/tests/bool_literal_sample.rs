//! A `true` or `false` member's value is checked on decode (dgtlrift/cddlc#342),
//! so the generated round-trip test gives it that value, not `false` for each.

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn the_test_holds_the_members_value() {
    let parsed = parse_cddl(
        "flags = { always: true, never: false, ? enabled: bool }",
        PathBuf::from("flags.cddl"),
    )
    .expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let test = DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("_test.dart"))
        .expect("the test")
        .content;
    assert!(test.contains("always: true,"), "{test}");
    assert!(test.contains("never: false,"), "{test}");
}
