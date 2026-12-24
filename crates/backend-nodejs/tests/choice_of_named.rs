//! A member of a choice of named types is written as the first alternative
//! that takes it (RFC 8990's `locator-option / []`, dgtlrift/cddlc#438).

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    NodeJsBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

const PICK: &str = "pick = [x: opt / empty]\nopt = [k: 1, v: tstr] / [k: 2, v: uint]\nempty = []\n";

#[test]
fn a_choice_of_named_types_tries_each() {
    let g = generate(PICK, Format::Cbor);
    assert!(
        g.contains(", [[encodeOpt, decodeOpt], [encodeEmpty, decodeEmpty]]));"),
        "{g}"
    );
    let g = generate(PICK, Format::Json);
    assert!(
        g.contains("try { const b = encodeOpt(v); decodeOpt(b);"),
        "{g}"
    );
    assert!(!g.contains("items.push(val.x);"), "{g}");
}
