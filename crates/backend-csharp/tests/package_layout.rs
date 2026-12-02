//! The library is a project of its own, packable as a NuGet package; its
//! tests are another, and a solution holds both.

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn library_tests_and_solution_are_separate() {
    let parsed = parse_cddl("x = uint", PathBuf::from("sensor.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = CSharpBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate");
    let file = |p: &str| {
        out.files
            .iter()
            .find(|f| f.path == p)
            .unwrap_or_else(|| panic!("{p}"))
            .content
            .clone()
    };
    let lib = file("sensor-cbor/src/sensor-cbor.csproj");
    assert!(lib.contains("<IsPackable>true</IsPackable>"), "{lib}");
    assert!(lib.contains("<PackageId>sensor-cbor</PackageId>"), "{lib}");
    assert!(!lib.contains("xunit"), "{lib}");
    let tests = file("sensor-cbor/tests/sensor-cbor.Tests.csproj");
    assert!(
        tests.contains(r#"<ProjectReference Include="../src/sensor-cbor.csproj" />"#),
        "{tests}"
    );
    assert!(tests.contains("<IsPackable>false</IsPackable>"), "{tests}");
    let sln = file("sensor-cbor/sensor-cbor.sln");
    assert!(sln.contains(r#""src\sensor-cbor.csproj""#), "{sln}");
    assert!(sln.contains(r#""tests\sensor-cbor.Tests.csproj""#), "{sln}");
}
