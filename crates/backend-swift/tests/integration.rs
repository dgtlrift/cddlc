//! The Swift backend's output (dgtlrift/cddlc#173): a SwiftPM package with a
//! file per type, its runtime, and XCTest tests. The generated code itself is
//! built and tested by `backend-buildtest` (`test_build_swift`).

use std::path::PathBuf;

use backend_swift::{swift_case, swift_module, swift_prop, type_names, SwiftBackend};
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn module(src: &str, file: &str) -> cddlc_ir::IrModule {
    let parsed = parse_cddl(src, PathBuf::from(file)).expect("parse");
    lower(&parsed.value, 16, 64).expect("lower").module
}

fn files_for(src: &str, file: &str, opts: &CodegenOptions) -> Vec<(String, String)> {
    SwiftBackend
        .generate(&module(src, file), opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

fn files(src: &str) -> Vec<(String, String)> {
    files_for(src, "iot.cddl", &CodegenOptions::default())
}

fn get<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    &files
        .iter()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| {
            let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
            panic!("{path} not in {paths:?}")
        })
        .1
}

#[test]
fn package_layout() {
    let f = files("reading = { id: uint, ? note: tstr }\nlevel = \"low\" / \"high\"");
    let paths: Vec<&str> = f.iter().map(|(p, _)| p.as_str()).collect();
    for p in [
        "iot-cbor/Package.swift",
        "iot-cbor/Sources/Iot/CddlRuntime.swift",
        "iot-cbor/Sources/Iot/Reading.swift",
        "iot-cbor/Sources/Iot/Level.swift",
        "iot-cbor/Tests/IotTests/RoundtripTests.swift",
    ] {
        assert!(paths.contains(&p), "{p} not in {paths:?}");
    }
    // No `.regexp`, no tables.
    assert!(!paths.iter().any(|p| p.ends_with("CddlRegexps.swift")));
    let pkg = get(&f, "iot-cbor/Package.swift");
    assert!(
        pkg.starts_with("// swift-tools-version:5.9\n"),
        "the tools version must be the first line: {pkg}"
    );
    assert!(
        pkg.contains(r#".target(name: "Iot", path: "Sources/Iot")"#),
        "{pkg}"
    );
    assert!(pkg.contains(r#".testTarget(name: "IotTests""#), "{pkg}");
    let rt = get(&f, "iot-cbor/Sources/Iot/CddlRuntime.swift");
    assert!(rt.contains("// The CBOR codec"), "{rt}");
    assert!(!rt.contains("import Foundation"), "{rt}");
}

#[test]
fn json_gets_the_json_codec() {
    let f = files_for(
        "reading = { id: uint }",
        "iot.cddl",
        &CodegenOptions {
            format: Format::Json,
            ..CodegenOptions::default()
        },
    );
    let rt = get(&f, "iot-json/Sources/Iot/CddlRuntime.swift");
    assert!(rt.contains("// The JSON codec"), "{rt}");
    assert!(!rt.contains("// The CBOR codec"), "{rt}");
}

#[test]
fn a_map_is_a_struct_with_an_initializer() {
    let f = files("reading = { id: uint, ? note: tstr, temp: float32, raw: bstr }");
    let r = get(&f, "iot-cbor/Sources/Iot/Reading.swift");
    assert!(
        r.contains("public struct Reading: Hashable, Sendable {"),
        "{r}"
    );
    assert!(r.contains("public var id: UInt64"), "{r}");
    assert!(r.contains("public var note: String?"), "{r}");
    assert!(r.contains("public var temp: Double"), "{r}");
    assert!(r.contains("public var raw: [UInt8]"), "{r}");
    assert!(
        r.contains("public init(id: UInt64, note: String? = nil, temp: Double, raw: [UInt8]) {"),
        "{r}"
    );
    // A float32 member is written as a float32.
    assert!(r.contains("Cddl.f32(v.temp)"), "{r}");
    // Strict: a member the schema doesn't name is an error.
    assert!(
        r.contains("try Cddl.onlyNamed(m, [\"id\", \"note\", \"temp\", \"raw\"], \"Reading\")"),
        "{r}"
    );
    assert!(
        r.contains("try Cddl.requireAll(m, [\"id\", \"temp\", \"raw\"], \"Reading\", map)"),
        "{r}"
    );
}

#[test]
fn a_literal_choice_has_raw_values() {
    let f = files("level = \"low\" / \"high\"\ncode = 1 / 2 / -3");
    let l = get(&f, "iot-cbor/Sources/Iot/Level.swift");
    assert!(
        l.contains("public enum Level: String, Hashable, Sendable, CaseIterable {"),
        "{l}"
    );
    assert!(l.contains("case low = \"low\""), "{l}");
    let c = get(&f, "iot-cbor/Sources/Iot/Code.swift");
    assert!(c.contains("public enum Code: Int64,"), "{c}");
    assert!(c.contains("case m3 = -3") || c.contains("= -3"), "{c}");
}

#[test]
fn a_choice_of_types_has_associated_values() {
    let f = files("shape = circle / square / null\ncircle = { r: uint }\nsquare = [side: uint]");
    let s = get(&f, "iot-cbor/Sources/Iot/Shape.swift");
    assert!(
        s.contains("public indirect enum Shape: Hashable, Sendable {"),
        "{s}"
    );
    assert!(s.contains("case circle(Circle)"), "{s}");
    assert!(s.contains("case null"), "{s}");
    // `null` is CBOR null, and decodes first.
    assert!(s.contains("case .null: raw = Cddl.null()"), "{s}");
    assert!(s.contains("if item.isNull { return .null }"), "{s}");
    // Each alternative's failure goes into the error.
    assert!(
        s.contains("attempts.append(\"circle: \" + e.message)"),
        "{s}"
    );
}

#[test]
fn a_struct_that_holds_itself_boxes_the_member() {
    let f = files("tree = { value: int, ? left: tree }");
    let t = get(&f, "iot-cbor/Sources/Iot/Tree.swift");
    assert!(t.contains("private var _box_left: CddlBox<Tree?>"), "{t}");
    assert!(t.contains("get { _box_left.value }"), "{t}");
    assert!(t.contains("self._box_left = CddlBox(left)"), "{t}");
    assert!(t.contains("public var value: Int64\n"), "{t}");
}

#[test]
fn an_alias_is_a_typealias_with_a_codec() {
    let f = files("port = uint .le 65535\nname = tstr .size (1..16)");
    let p = get(&f, "iot-cbor/Sources/Iot/Port.swift");
    assert!(p.contains("public typealias Port = UInt64"), "{p}");
    assert!(p.contains("public enum PortCodec {"), "{p}");
    assert!(
        p.contains(
            "if !(v <= 65535) { try Cddl.violated(\"Port\", \"value must be <= 65535\", \"\") }"
        ),
        "{p}"
    );
    let n = get(&f, "iot-cbor/Sources/Iot/Name.swift");
    assert!(n.contains("v.utf8.count >= 1 && v.utf8.count <= 16"), "{n}");
}

#[test]
fn a_regexp_is_checked_on_its_table() {
    let f = files("code = tstr .regexp \"[A-Z]{3}-[0-9]+\"");
    let re = get(&f, "iot-cbor/Sources/Iot/CddlRegexps.swift");
    let name = cddlc_codegen::regexp_name("[A-Z]{3}-[0-9]+");
    assert!(
        re.contains(&format!("static let {name} = CddlRegexp(k: ")),
        "{re}"
    );
    let c = get(&f, "iot-cbor/Sources/Iot/Code.swift");
    assert!(
        c.contains(&format!("if !(CddlRegexps.{name}.matches(v)) {{ try Cddl.violated(\"Code\", \"must match [A-Z]{{3}}-[0-9]+\", \"\") }}")),
        "{c}"
    );
    // A test value the pattern takes.
    let t = get(&f, "iot-cbor/Tests/IotTests/RoundtripTests.swift");
    assert!(t.contains("let original: Iot.Code = \"AAA-0\""), "{t}");
}

#[test]
fn a_regexp_without_a_table_is_not_checked() {
    let f = files("word = tstr .regexp \"\\\\bab\\\\b\"");
    assert!(!f.iter().any(|(p, _)| p.ends_with("CddlRegexps.swift")));
    let w = get(&f, "iot-cbor/Sources/Iot/Word.swift");
    assert!(!w.contains("matches("), "{w}");
}

#[test]
fn tables_keep_their_entries_in_order() {
    let f = files("counts = { * tstr => uint }");
    let c = get(&f, "iot-cbor/Sources/Iot/Counts.swift");
    assert!(
        c.contains("public var entries: [CddlPair<String, UInt64>]"),
        "{c}"
    );
    assert!(c.contains("\"duplicate key\""), "{c}");
}

#[test]
fn dcbor_sorts_a_tables_entries() {
    let f = files_for(
        "counts = { * tstr => uint }",
        "iot.cddl",
        &CodegenOptions {
            dcbor: true,
            ..CodegenOptions::default()
        },
    );
    let c = get(&f, "iot-cbor/Sources/Iot/Counts.swift");
    assert!(c.contains("pairs = try Cddl.sortPairs(pairs)"), "{c}");
}

#[test]
fn names_avoid_keywords_and_the_standard_library() {
    assert_eq!(swift_prop("class"), "class_");
    assert_eq!(swift_prop("2nd"), "m2nd");
    assert_eq!(swift_prop("odd key"), "oddKey");
    assert_eq!(swift_prop("hashValue"), "hashValue_");
    assert_eq!(swift_case("decode"), "decode_");
    assert_eq!(swift_module("iot-sensor", None), "IotSensor");
    assert_eq!(swift_module("x", Some("acme.iot")), "AcmeIot");
    // A module named `Any` can't be imported.
    assert_eq!(swift_module("any", None), "AnySchema");
    assert_eq!(swift_module("string", None), "StringSchema");
    assert_eq!(swift_module("data", None), "DataSchema");
    let m = module(
        "result = { ok: bool }\ntype = uint\nstring = tstr\nResult = int",
        "names.cddl",
    );
    let names = type_names(&m, "Names");
    assert_eq!(names["result"], "Result_");
    assert_eq!(names["type"], "Type_");
    assert_eq!(names["string"], "String_");
    // Unique in any case: `Result` would be `Result_` again.
    assert_eq!(names["Result"], "Result_2");
    // A type named like the module gets a number: `Names.Names` couldn't name it.
    let m = module("names = { a: uint }\nb = names", "names.cddl");
    assert_eq!(type_names(&m, "Names")["names"], "Names2");
}

#[test]
fn a_tagged_type_writes_its_tag() {
    let f = files("stamp = #6.1(uint)\nwrapped = #6.42({ a: uint })");
    let s = get(&f, "iot-cbor/Sources/Iot/Stamp.swift");
    assert!(s.contains("Cddl.tag(1, Cddl.uint(v))"), "{s}");
    let w = get(&f, "iot-cbor/Sources/Iot/Wrapped.swift");
    assert!(w.contains("return Cddl.tag(42, Cddl.map(m))"), "{w}");
    assert!(
        w.contains("let map = try Cddl.untag(raw, 42, \"Wrapped\")"),
        "{w}"
    );
    let t = get(&f, "iot-cbor/Tests/IotTests/RoundtripTests.swift");
    assert!(t.contains("XCTAssertEqual(data[0] >> 5, 6)"), "{t}");
}

#[test]
fn a_null_member_uses_its_value() {
    // `if let x = v.gone { ... }` must use `x`: the build tests treat an
    // unused binding's warning as an error.
    let f = files("flags = { ? gone: null, always: true }");
    let s = get(&f, "iot-cbor/Sources/Iot/Flags.swift");
    assert!(
        s.contains("if let x = v.gone { m.append(CddlEntry(Cddl.text(\"gone\"), Cddl.null(x))) }"),
        "{s}"
    );
}

#[test]
fn an_optional_item_keeps_a_null_that_is_there() {
    // A `CddlItem` member (`any`, an inline choice of types) holds null
    // itself, so a null that's there isn't read as absent (RFC 9526's
    // `? dm_acl: hna-acl / [+ hna-acl]`).
    let f = files("conf = { ? acl: acl / [+ acl], ? x: any, ? n: tstr }\nacl = { a: uint }");
    let c = get(&f, "iot-cbor/Sources/Iot/Conf.swift");
    assert!(c.contains("Cddl.present(m, \"acl\", true)"), "{c}");
    assert!(c.contains("Cddl.present(m, \"x\", true)"), "{c}");
    assert!(c.contains("Cddl.present(m, \"n\") ?"), "{c}");
}
