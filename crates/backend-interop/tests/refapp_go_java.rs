//! The Go and Java reference applications (dgtlrift/cddlc#164): emitted with
//! the interop output, each knowing every type by its CDDL name and calling
//! the generated library's decoder and encoder.

use std::path::PathBuf;

use backend_interop::{generate, InteropLangs};
use cddlc_codegen::CodegenOptions;
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn files(langs: InteropLangs) -> Vec<(String, String)> {
    let src = "sensor-reading = { id: uint, value: float32 }\nstatus = \"ok\" / \"error\"";
    let parsed = parse_cddl(src, PathBuf::from("iot.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    generate(&m, &langs, &CodegenOptions::default())
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

fn get<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    &files
        .iter()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| panic!("{path}"))
        .1
}

#[test]
fn the_go_app_imports_the_module_and_knows_each_type() {
    let f = files(InteropLangs {
        go: true,
        ..Default::default()
    });
    let app = get(&f, "iot-interop/go/refapp/main.go");
    assert!(app.contains("package main"), "{app}");
    assert!(app.contains("\tlib \"iot-cbor\"\n"), "{app}");
    assert!(
        app.contains("\"sensor-reading\": {\n\t\tdecode: func(b []byte) (any, error) { v, err := lib.DecodeSensorReading(b); return v, err },"),
        "{app}"
    );
    assert!(app.contains("return v.(lib.Status).Encode()"), "{app}");
    assert!(app.contains("\"language\": \"go\""), "{app}");
    // A panic in the library is a crash, not the app's.
    assert!(app.contains("recover()"), "{app}");
}

#[test]
fn the_java_app_is_in_the_package_and_knows_each_type() {
    let f = files(InteropLangs {
        java: true,
        ..Default::default()
    });
    let app = get(&f, "iot-interop/java/RefApp.java");
    assert!(app.contains("package iot;"), "{app}");
    assert!(app.contains("public final class RefApp {"), "{app}");
    assert!(
        app.contains("TYPES.put(\"sensor-reading\", new RefAppCodec(iot.SensorReading::decode, v -> ((iot.SensorReading) v).encode()));"),
        "{app}"
    );
    // JDK classes in full: a generated class named `Path` or `Map` doesn't
    // clash with an import.
    assert!(!app.contains("\nimport "), "{app}");
    assert!(
        app.contains("java.nio.file.Files.readAllBytes(java.nio.file.Path.of(path))"),
        "{app}"
    );
    assert!(app.contains("report.put(\"language\", \"java\");"), "{app}");
}

#[test]
fn no_app_without_its_language() {
    let f = files(InteropLangs {
        python: true,
        ..Default::default()
    });
    assert!(!f
        .iter()
        .any(|(p, _)| p.ends_with("refapp/main.go") || p.ends_with("RefApp.java")));
}

#[test]
fn a_type_named_like_the_java_app_is_renamed() {
    assert_eq!(backend_java::java_type_name("ref-app"), "RefApp_");
    assert_eq!(backend_java::java_type_name("path"), "Path");
}
