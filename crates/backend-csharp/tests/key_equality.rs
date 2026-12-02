//! A map's keys find their entries (dgtlrift/cddlc#287): a choice's classes
//! are equal when their encodings are, as CBOR compares a map's keys, and a
//! dictionary with byte-string keys compares them by their bytes.

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    let out = CSharpBackend
        .generate(&lowered.module, &opts)
        .expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_choice_compares_by_its_cbor() {
    let g = generate(
        "hdr = { alg: int, * label => any }\nlabel = int / tstr",
        Format::Cbor,
    );
    assert!(
        g.contains(
            "ReferenceEquals(this, obj) || obj is Label other && \
             Cddl_.SameEncoding(() => Cddl_.Encoded(Encode), () => Cddl_.Encoded(other.Encode));"
        ),
        "{g}"
    );
    assert!(
        g.contains(
            "public override int GetHashCode() => Cddl_.EncodingHash(() => Cddl_.Encoded(Encode));"
        ),
        "{g}"
    );
    assert!(g.contains("public static bool SameEncoding("), "{g}");
    assert!(
        g.contains("public static byte[] Encoded(Action<CborWriter> encode)"),
        "{g}"
    );
}

#[test]
fn a_choice_compares_by_its_json() {
    let g = generate("shape = circle / tstr\ncircle = { r: uint }", Format::Json);
    assert!(
        g.contains("obj is Shape other && Cddl_.SameEncoding(ToJson, other.ToJson);"),
        "{g}"
    );
    assert!(
        g.contains("public override int GetHashCode() => Cddl_.EncodingHash(ToJson);"),
        "{g}"
    );
    assert!(g.contains("public static bool SameEncoding("), "{g}");
}

#[test]
fn byte_string_keys_compare_by_their_bytes() {
    let g = generate("b = { * bstr => uint }", Format::Cbor);
    assert!(
        g.contains("public Dictionary<byte[], ulong> Entries { get; } = new(Cddl_.Bytes);"),
        "{g}"
    );
    assert!(
        g.contains("public static readonly IEqualityComparer<byte[]> Bytes"),
        "{g}"
    );
    // Other keys keep the default comparer.
    let t = generate("t = { * tstr => uint }", Format::Cbor);
    assert!(!t.contains("new(Cddl_.Bytes)"), "{t}");
}
