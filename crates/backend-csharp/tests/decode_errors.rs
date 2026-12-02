//! A decode error says where and why (dgtlrift/cddlc#164): `FromCbor`
//! throws a `CborDecodeException` with the path from the root, the byte
//! offset, the item found and what was expected; each member and item adds
//! its step to the path while it decodes.

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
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
    let out = CSharpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn runtime_has_decode_error() {
    let cs = source();
    assert!(
        cs.contains("public sealed class CborDecodeException : CborContentException"),
        "{cs}"
    );
    assert!(
        cs.contains(
            "public static T Decode<T>(byte[] data, string type, Func<CborReader, T> decode)"
        ),
        "{cs}"
    );
    assert!(
        cs.contains(
            "public static Plan FromCbor(byte[] data) => Cddl_.Decode(data, \"Plan\", Decode);"
        ),
        "{cs}"
    );
}

#[test]
fn members_and_items_add_their_steps() {
    let cs = source();
    assert!(cs.contains("Cddl_.Enter(\".name\", \"tstr\");"), "{cs}");
    assert!(cs.contains("Cddl_.Enter(\"[1]\", \"uint\");"), "{cs}");
    assert!(cs.contains("Cddl_.Enter($\"[{i}]\", \"step\");"), "{cs}");
    assert!(cs.contains("Cddl_.Enter($\"[{read}]\", \"uint\");"), "{cs}");
    assert!(cs.contains("Cddl_.Leave();"), "{cs}");
}

#[test]
fn errors_say_what_was_expected() {
    let cs = source();
    assert!(
        cs.contains("throw Cddl_.Fail(\"member 'name' (Plan)\");"),
        "{cs}"
    );
    assert!(
        cs.contains("throw Cddl_.Fail(\"no other members (Plan)\", Cddl_.Seg(key));"),
        "{cs}"
    );
    assert!(cs.contains("\"value must be <= 5\""), "{cs}");
    assert!(
        cs.contains("Cddl_.Choice(reader, \"circle / square\","),
        "{cs}"
    );
    assert!(
        cs.contains("public void Plan_DecodeError_SaysWhere()"),
        "{cs}"
    );
}
