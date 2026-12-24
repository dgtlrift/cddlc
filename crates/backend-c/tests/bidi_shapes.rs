//! Shapes from webdriver-bidi that test values and roundtrip checks get
//! wrong (dgtlrift/cddlc#443).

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

/// A pointer member's target, a choice of records, is the first record with
/// its literals (CBOR only: JSON's text is a `char[]`).
#[test]
fn a_choice_target_holds_its_literals() {
    let src = "lv = chan / mapv\nchan = { type: \"channel\", value: tstr }\nmapv = { type: \"map\", value: mapping }\nmapping = [* pair]\npair = [k: lv / tstr, v: lv]\n";
    let g = generate(src, Format::Cbor);
    assert!(
        g.contains("    static lv_t _v_target;\n    _v_target.tag = LV_CHAN;\n    _v_target.value.Chan.type = (cbor_str_t){ \"channel\", 7 };\n"),
        "{g}"
    );
    let g = generate(src, Format::Json);
    assert!(!g.contains("cbor_str_t"), "{g}");
}
