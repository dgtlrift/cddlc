//! Reference apps that agree on where a decode failed (dgtlrift/cddlc#318):
//! a repeated group's member at its index in the array, a tag's wrong content
//! at the tag, and a type-or-null's error from inside the type.

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "pairs = [+ (name: tstr, value: int)]\n\
                      info = { id: tstr, children: info-list / null }\n\
                      info-list = [* info]\n\
                      stamp = #6.1(uint)\n\
                      event = { at: #6.1(uint) }\n\
                      counters = { name: tstr, * int => uint }";

fn source() -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CSharpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn a_type_or_null_is_not_a_choice() {
    // The list's own error, with its index, is the error.
    let s = source();
    assert!(
        s.contains("(reader.PeekState() == CborReaderState.Null ? (object?)Cddl_.ReadNull(reader) : (object?)global::"),
        "{s}"
    );
}

#[test]
fn a_wrong_tag_is_a_decode_error() {
    let s = source();
    assert!(!s.contains("Unexpected CBOR tag"), "{s}");
    assert!(s.contains("throw Cddl_.Fail(\"tag 1\");"), "{s}");
    assert!(
        s.contains("static string? Diag(ReadOnlyMemory<byte> data, int offset, string expected)"),
        "{s}"
    );
}

#[test]
fn an_other_key_of_another_type_is_an_unknown_member() {
    let s = source();
    assert!(
        s.contains("public static T OtherKey<T>(Func<T> read, string expected, string step)"),
        "{s}"
    );
    assert!(
        s.contains("\"no other members (Counters)\", Cddl_.Seg(key));"),
        "{s}"
    );
}
