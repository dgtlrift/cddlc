//! The tests' project runs on a newer .NET when 8.0 isn't installed (an SDK
//! 9 or 10 alone builds net8.0, but its test host needs a runtime).

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn tests_roll_forward_to_a_newer_runtime() {
    let parsed = parse_cddl("x = uint", PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CSharpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    let tests = out
        .files
        .iter()
        .find(|f| f.path.ends_with(".Tests.csproj"))
        .expect("tests project");
    assert!(
        tests.content.contains("<RollForward>Major</RollForward>"),
        "{}",
        tests.content
    );
}
