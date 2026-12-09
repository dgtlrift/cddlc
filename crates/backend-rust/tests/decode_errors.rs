//! Rust decode errors that say where and why (dgtlrift/cddlc#164): minicbor's
//! error has the position of the item that failed, the generated code gives
//! its own errors one, and `cddlc_runtime::errors` turns it into the path from
//! the root, the offset, the item found and what was expected.

use std::path::PathBuf;

use backend_rust::RustBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn lib_rs(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    RustBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("src/lib.rs"))
        .expect("lib.rs")
        .content
}

const SCHEMA: &str = "msg = { id: uint .le 9, at: #6.1(uint), ? kids: msg-list / null }\n\
                      msg-list = [* msg]\n\
                      link = msg / null";

#[test]
fn the_runtime_explains_an_error() {
    let s = lib_rs(SCHEMA, Format::Cbor);
    assert!(s.contains("pub mod errors {"), "{s}");
    assert!(s.contains("pub fn decode<'i, T: minicbor::Decode<'i, ()>>(bytes: &'i [u8]) -> Result<T, DecodeFailure>"), "{s}");
    assert!(
        s.contains("pub fn explain(bytes: &[u8], e: &minicbor::decode::Error) -> DecodeFailure"),
        "{s}"
    );
    // JSON output has no minicbor.
    assert!(!lib_rs(SCHEMA, Format::Json).contains("pub mod errors {"));
}

#[test]
fn the_generated_errors_have_positions() {
    let s = lib_rs(SCHEMA, Format::Cbor);
    assert!(s.contains("let _cddlc_p0 = d.position();"), "{s}");
    assert!(
        s.contains("DecodeError::message(\"member 'id'\").at(_cddlc_p0)"),
        "{s}"
    );
    assert!(
        s.contains("DecodeError::message(\"no other members (msg)\").at(d.position())"),
        "{s}"
    );
    assert!(
        s.contains("DecodeError::message(\"tag 1\").at(cddlc_pt)"),
        "{s}"
    );
    assert!(s.contains(".at(_cddlc_pv)"), "{s}");
    assert!(s.contains("DecodeError::message(\"constraint: "), "{s}");
}

#[test]
fn a_members_type_or_null_is_that_type() {
    // The member's own choice: not null, the list's error is the error.
    let s = lib_rs(SCHEMA, Format::Cbor);
    assert!(
        s.contains("return Ok(MsgKids::MsgList(<MsgList as Decode<'b, ()>>::decode(d, ctx)?));")
            || s.contains("return Ok(MsgKids::MsgList(decode_msg_list(d, ctx)?));"),
        "{s}"
    );
    // A named rule is a choice: it tries the type on a probe.
    let link = &s[s.find("impl<'b> Decode<'b, ()> for Link").expect("Link")..];
    assert!(link.contains("let mut probe = d.clone();"), "{link}");
}
