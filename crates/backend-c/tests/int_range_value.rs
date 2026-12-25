//! A test or default value of a member with a range holds a value inside
//! it when 0 isn't (RFC 9171's `block-number: (uint .gt 1)`,
//! dgtlrift/cddlc#440).

use std::path::PathBuf;

use backend_c::CBackend;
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
    CBackend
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
fn a_filled_value_is_inside_the_range() {
    let g = generate(BLOCK, Format::Cbor);
    assert!(g.contains("original.value.Blk.num = 2U;"), "{g}");
}

/// A plain alias of a record, through another alias too, is that record's
/// typedef, and its test value is filled like the record's.
#[test]
fn a_record_alias_is_filled() {
    let g = generate(BLOCK, Format::Cbor);
    for t in ["wrap", "wrap2"] {
        let test = format!("static void test_t_{t}_roundtrip(void) {{\n    static {t}_t original = {{0}};\n    original.code = 1U;\n    original.num = 2U;\n");
        assert!(g.contains(&test), "{t}: {g}");
    }
}
