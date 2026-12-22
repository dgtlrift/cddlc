//! A map with several computed members records its other entries' wire order
//! and walks them (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_swift::SwiftBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn swift(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    SwiftBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn several_members_get_the_walk() {
    let out = swift("m = { * nint => tstr, * uint => uint }");
    assert!(
        out.contains("public var otherOrder: CddlWireOrder<OtherPlace>"),
        "{out}"
    );
    assert!(
        out.contains("public enum OtherMember: Hashable, Sendable {"),
        "{out}"
    );
    assert!(
        out.contains("public enum Other: Hashable, Sendable {"),
        "{out}"
    );
    assert!(out.contains("public var others: [Other] {"), "{out}");
    assert!(
        out.contains("order.append(M.OtherPlace(.extra2, rest2.count))"),
        "{out}"
    );
    assert!(out.contains("otherOrder: [OtherPlace] = []"), "{out}");
    // The runtime's order compares equal to any other.
    assert!(
        out.contains("public static func == (_: CddlWireOrder, _: CddlWireOrder) -> Bool { true }"),
        "{out}"
    );
    assert!(
        out.contains("XCTAssertEqual(decoded.others, original.others)"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = swift("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("otherOrder"), "{out}");
    assert!(!out.contains("var others"), "{out}");
}

#[test]
fn names_step_aside() {
    let out = swift(
        "m = { others: uint, other-order: uint, * nint => tstr, * uint => uint }\nother = uint",
    );
    assert!(
        out.contains("public enum CddlcOther: Hashable, Sendable {"),
        "{out}"
    );
    assert!(
        out.contains("public var cddlcOthers: [CddlcOther] {"),
        "{out}"
    );
    assert!(
        out.contains("public var cddlcOtherOrder: CddlWireOrder<OtherPlace>"),
        "{out}"
    );
}
