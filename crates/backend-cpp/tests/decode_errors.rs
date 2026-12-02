//! A decode error says where and why (dgtlrift/cddlc#164): `decode_bytes`
//! fills a `DecodeError` with the path from the root, the byte offset, the
//! item found and what was expected; each member and item adds its step to
//! the path while it decodes, and a failure says what was missing.

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn source() -> String {
    let src =
        "plan = { name: tstr, steps: [* step], ? meta: { 1 => uint }, ? weight: uint .le 5 }\n\
               step = { id: uint, ok: bool }\n\
               shape = circle / square\n\
               circle = { r: uint }\n\
               square = [side: uint, label: tstr]";
    let parsed = parse_cddl(src, PathBuf::from("e.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CppBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn header_has_decode_error() {
    let cpp = source();
    assert!(cpp.contains("struct DecodeError {"), "{cpp}");
    assert!(
        cpp.contains("inline int decode_bytes(const uint8_t *data, std::size_t len, T &out"),
        "{cpp}"
    );
    assert!(
        cpp.contains("inline const char *cddl_name(const Plan *) { return \"plan\"; }"),
        "{cpp}"
    );
    assert!(cpp.contains("#ifndef CDDLC_NO_DECODE_ERRORS"), "{cpp}");
}

#[test]
fn members_and_items_add_their_steps() {
    let cpp = source();
    assert!(cpp.contains("detail::enter(\"name\", \"tstr\");"), "{cpp}");
    assert!(cpp.contains("detail::enter_index(1LL, \"uint\");"), "{cpp}");
    assert!(
        cpp.contains("detail::enter_index(static_cast<long long>(_at), \"uint\");"),
        "{cpp}"
    );
    assert!(cpp.contains("detail::leave();"), "{cpp}");
}

#[test]
fn failures_say_what_was_expected() {
    let cpp = source();
    assert!(
        cpp.contains("return detail::fail(\"member 'name' (Plan)\");"),
        "{cpp}"
    );
    assert!(
        cpp.contains("return detail::fail(\"no other members (Plan)\");"),
        "{cpp}"
    );
    assert!(
        cpp.contains("return detail::fail(\"value must be <= 5\", true);"),
        "{cpp}"
    );
    assert!(
        cpp.contains("detail::attempt(_attempts, \"circle\", _depth);"),
        "{cpp}"
    );
    assert!(
        cpp.contains(
            "return detail::fail(\"one of circle / square\", false, std::move(_attempts));"
        ),
        "{cpp}"
    );
    assert!(
        cpp.contains("static void test_plan_decode_error() {"),
        "{cpp}"
    );
}
