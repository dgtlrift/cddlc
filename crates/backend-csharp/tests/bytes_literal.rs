//! A byte-string literal (`sig = b64'AQID'`) is checked on decode in C#, as
//! a text or integer literal is (dgtlrift/cddlc#352): by its bytes, since
//! `==` on a `byte[]` compares references. Its default is the literal.

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    CSharpBackend
        .generate(&lowered.module, &opts)
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const SRC: &str = "sig = b64'AQID'\nm = { s: h'0102', ? o: h'03', t: tstr }";

#[test]
fn an_alias_checks_its_bytes() {
    let s = generate(SRC, Format::Cbor);
    assert!(
        s.contains(
            "if (!(System.Linq.Enumerable.SequenceEqual(value, new byte[] { 0x01, 0x02, 0x03 })))"
        ),
        "{s}"
    );
    assert!(
        s.contains("public static Sig Default => new(new byte[] { 0x01, 0x02, 0x03 });"),
        "{s}"
    );
    assert!(!s.contains("null /* bytes */"), "{s}");
}

#[test]
fn a_member_checks_its_bytes_in_cbor_and_json() {
    for format in [Format::Cbor, Format::Json] {
        let s = generate(SRC, format);
        assert!(
            s.contains("new byte[] { 0x01, 0x02 })))"),
            "{format:?}: {s}"
        );
        assert!(s.contains("new byte[] { 0x03 })))"), "{format:?}: {s}");
        assert!(
            s.contains("public byte[] S { get; set; } = new byte[] { 0x01, 0x02 };"),
            "{format:?}: {s}"
        );
    }
}
