//! Shapes from webdriver-bidi that test values and roundtrip checks get
//! wrong (dgtlrift/cddlc#443).

use std::path::PathBuf;

use backend_go::GoBackend;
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
    GoBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where a recursive value's nesting stops, a member pinned to a literal
/// still holds it (`type: "node"`).
#[test]
fn a_cut_off_value_keeps_its_literals() {
    let g = generate(
        "node = { type: \"node\", ? value: props }\nprops = { ? shadowRoot: node / null, n: uint }\n",
        Format::Cbor,
    );
    assert!(!g.contains("Node{}"), "{g}");
    assert!(!g.contains("Type: \"\""), "{g}");
}
