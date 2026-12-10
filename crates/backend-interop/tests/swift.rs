//! Swift's interop harness and reference application (dgtlrift/cddlc#173):
//! XCTest tests to put in the package's `Tests/<Module>Tests/`, and an
//! executable target's `main.swift`. `scripts/interop.sh swift` and
//! `scripts/refapp-matrix.py` build and run them.

use std::path::PathBuf;

use backend_interop::{generate, InteropLangs};
use cddlc_codegen::CodegenOptions;
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "\
msg = { id: uint, ? note: tstr, temp: float32, flag: bool }
level = \"low\" / \"high\"
shape = circle / null
circle = { r: uint }
port = uint .le 65535
bundle = [* uint]
";

fn file(suffix: &str) -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("demo.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let langs = InteropLangs {
        swift: true,
        ..Default::default()
    };
    generate(&m, &langs, &CodegenOptions::default())
        .into_iter()
        .find(|f| f.path.ends_with(suffix))
        .unwrap_or_else(|| panic!("no {suffix}"))
        .content
}

#[test]
fn the_harness_checks_values_and_bytes() {
    let h = file("swift/InteropTests.swift");
    assert!(h.contains("import XCTest\nimport Demo\n"), "{h}");
    assert!(h.contains("final class InteropTests: XCTestCase {"), "{h}");
    // Types are qualified by the module: XCTest imports Foundation, whose
    // `Bundle` would make `bundle`'s ambiguous.
    assert!(h.contains("let got = try Demo.Msg.decode(bytes(\""), "{h}");
    assert!(
        h.contains("let got = try Demo.Bundle.decode(bytes(\""),
        "{h}"
    );
    assert!(h.contains("XCTAssertEqual(got.id, 42)"), "{h}");
    assert!(h.contains("XCTAssertEqual(got.flag, true)"), "{h}");
    assert!(
        h.contains("XCTAssertEqual(got.temp, 1.5, accuracy: 1e-4)"),
        "{h}"
    );
    // An alias decodes with its codec, and is the value itself.
    assert!(h.contains("try Demo.PortCodec.decode(bytes(\""), "{h}");
    // An enum with raw values is compared with its case.
    assert!(h.contains("XCTAssertEqual(got, Demo.Level.low)"), "{h}");
    // Each vector is encoded back to its bytes.
    assert!(
        h.contains("XCTAssertEqual(hex(try Demo.Msg.encode(got)), \""),
        "{h}"
    );
}

#[test]
fn the_app_decodes_and_encodes_each_type() {
    let a = file("swift/refapp/main.swift");
    assert!(a.contains("import Foundation\nimport Demo\n"), "{a}");
    assert!(
        a.contains("    case \"msg\": return Codec(decode: { try Demo.Msg.decode($0) }, encode: { try Demo.Msg.encode($0 as! Demo.Msg) })"),
        "{a}"
    );
    assert!(
        a.contains("    case \"port\": return Codec(decode: { try Demo.PortCodec.decode($0) }, encode: { try Demo.PortCodec.encode($0 as! Demo.Port) })"),
        "{a}"
    );
    // A decode error's report says where and why.
    assert!(a.contains("(\"path\", .s(e.path))"), "{a}");
    assert!(
        a.contains("\"constraint-violation\" : \"decode-error\""),
        "{a}"
    );
    assert!(a.contains("(\"language\", .s(\"swift\"))"), "{a}");
    for cmd in ["\"types\"", "\"decode\"", "\"roundtrip\"", "\"batch\""] {
        assert!(a.contains(cmd), "{cmd}: {a}");
    }
}
