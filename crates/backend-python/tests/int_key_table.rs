//! A table keyed by integers reads JSON's decimal keys back as integers
//! (RFC 9594's `&(error-id: 0) => int`, dgtlrift/cddlc#446).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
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
fn a_json_integer_key_is_read_as_an_integer() {
    let src = "t = { * uint => int }\n";
    let json = generate(src, Format::Json);
    assert!(json.contains("int(key) if isinstance(key, str)"), "{json}");
    let cbor = generate(src, Format::Cbor);
    assert!(!cbor.contains("int(key) if isinstance(key, str)"), "{cbor}");
}
