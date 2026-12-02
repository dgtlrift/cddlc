//! An optional member that may be null (`? gone: nil`, `? x: int / null`)
//! keeps a null that's there (dgtlrift/cddlc#268): decoding tests whether its
//! key is there, not whether its value is null. Other optional members still
//! take a null as absent.

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(format: Format) -> String {
    let src = "m = { id: uint, ? gone: nil, ? x: int / null, ? t: tstr }";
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

#[test]
fn a_null_that_is_there_is_kept() {
    for format in [Format::Cbor, Format::Json] {
        let g = generate(format);
        assert!(
            g.contains("= m[\"gone\"] !== undefined"),
            "{format:?}:\n{g}"
        );
        assert!(g.contains("= m[\"x\"] !== undefined"), "{format:?}:\n{g}");
        assert!(g.contains("= m[\"t\"] != null"), "{format:?}:\n{g}");
        assert!(!g.contains("m[\"gone\"] != null"), "{format:?}:\n{g}");
    }
}
