//! Decoding checks `.regexp` (dgtlrift/cddlc#351), so the generated round-trip
//! tests give a member text its pattern takes, in both tests.

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn the_tests_hold_text_the_pattern_takes() {
    let parsed = parse_cddl(
        r#"rec = { code: tstr .regexp "[A-Z]{3}-[0-9]+" }"#,
        PathBuf::from("re.cddl"),
    )
    .expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let test = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("test_roundtrip.py"))
        .expect("the test")
        .content;
    assert!(!test.contains("code=\"hello\""), "{test}");
    assert!(!test.contains("code=\"\""), "{test}");
    assert_eq!(test.matches("code=\"AAA-0\"").count(), 2, "{test}");
}
