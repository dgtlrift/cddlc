//! In JSON, a choice's `bstr` alternative is decoded from base64url text when
//! no text alternative takes the text (RFC 9360's `COSE_X509 = bstr /
//! [2*certs: bstr]`, dgtlrift/cddlc#450).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn json(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format: Format::Json,
        ..CodegenOptions::default()
    };
    PythonBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_bstr_alternative_reads_base64url_text() {
    let out = json("x = bstr / [2*c: bstr]\n");
    assert!(
        out.contains("return cls(kind=\"Bstr\", value=_bytes(raw, at))"),
        "{out}"
    );
}

#[test]
fn a_text_alternative_still_takes_text() {
    let out = json("x = bstr / tstr\n");
    assert!(!out.contains("value=_bytes(raw, at))"), "{out}");
}
