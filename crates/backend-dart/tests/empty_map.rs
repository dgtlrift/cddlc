//! A map with no members (`empty = {}`) is a class with a constructor that
//! takes nothing: `const Empty({ });` isn't Dart (dgtlrift/cddlc#328, found
//! by the reference schema that added one).

use std::path::PathBuf;

use backend_dart::DartBackend;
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
    DartBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.clone())
        .collect()
}

#[test]
fn a_map_with_no_members_has_a_plain_constructor() {
    for format in [Format::Cbor, Format::Json] {
        let s = generate("doc = { a: empty }\nempty = {}", format);
        assert!(s.contains("const Empty();"), "{format:?}: {s}");
        assert!(!s.contains("const Empty({"), "{format:?}: {s}");
        // A map with members keeps its named parameters.
        assert!(s.contains("const Doc({"), "{format:?}: {s}");
    }
}
