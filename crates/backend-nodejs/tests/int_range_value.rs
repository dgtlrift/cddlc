//! A test or default value of a member with a range holds a value inside
//! it when 0 isn't (RFC 9171's `block-number: (uint .gt 1)`,
//! dgtlrift/cddlc#440).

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

const BLOCK: &str = "blk = [code: 1, num: (uint .gt 1), name: tstr]\npick = blk / [code: 2, x: tstr]\nwrap = blk\nwrap2 = wrap\n";

#[test]
fn a_default_value_is_inside_the_range() {
    let g = generate(BLOCK, Format::Cbor);
    assert!(
        g.contains("{ kind: \"Blk\", value: { code: 1n, num: 2n,"),
        "{g}"
    );
    assert!(!g.contains("num: 0n"), "{g}");
    let g = generate(BLOCK, Format::Json);
    assert!(!g.contains("num: 0,"), "{g}");
}
