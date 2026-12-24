//! A choice's `tstr` alternative holds its text, apart from its text
//! literals (dgtlrift/cddlc#234).

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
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
    let out = NodeJsBackend
        .generate(&lowered.module, &opts)
        .expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_tstr_alternative_holds_its_text() {
    for format in [Format::Cbor, Format::Json] {
        let g = generate("label = \"none\" / tstr", format);
        assert!(
            g.contains("{ readonly kind: \"Tstr\"; readonly value: string }"),
            "{g}"
        );
        assert!(
            g.contains("case \"none\": return { kind: \"None\" };"),
            "{g}"
        );
        assert!(
            g.contains("default: return { kind: \"Tstr\", value: inner };"),
            "{g}"
        );
        assert!(!g.contains("\"tstr\""), "{g}");
    }
}

#[test]
fn cbor_writes_the_held_text() {
    let g = generate("label = \"none\" / tstr", Format::Cbor);
    assert!(g.contains("enc.text((val as any).value); break;"), "{g}");
}

/// Text that isn't one of a choice's literals may be a named alternative's,
/// so it isn't refused in the switch (RFC 9115's `extendedKeyUsageType /=
/// oid`, dgtlrift/cddlc#451).
#[test]
fn other_text_tries_a_named_alternative() {
    let src = "k = \"serverAuth\" / oid\noid = text .regexp \"[0-2](\\\\.[0-9]+)*\"\n";
    for format in [Format::Cbor, Format::Json] {
        let out = generate(src, format);
        let i = out.find("case \"serverAuth\"").expect("the literal's case");
        let switch = &out[i..i + out[i..].find('}').expect("the switch's end")];
        assert!(!switch.contains("default:"), "{switch}");
    }
}

/// A `bstr` alternative is written as its bytes, base64url text in JSON, and
/// decoded from them, not written as null (RFC 9360's `COSE_X509 = bstr /
/// [2*certs: bstr]`, dgtlrift/cddlc#450).
#[test]
fn a_bstr_alternative_holds_its_bytes() {
    let src = "x = bstr / [2*c: bstr]\n";
    let cbor = generate(src, Format::Cbor);
    assert!(
        cbor.contains("enc.bytes((val as any).value); break;"),
        "{cbor}"
    );
    assert!(
        cbor.contains("if (inner instanceof Uint8Array) return { kind: \"Bstr\""),
        "{cbor}"
    );
    let json = generate(src, Format::Json);
    assert!(
        json.contains("JSON.stringify(toBase64Url((val as any).value))"),
        "{json}"
    );
    assert!(json.contains("value: fromBase64Url(inner) }"), "{json}");
}
