//! A choice of integer literals (`&( a: 0, b: 2 )`, `1 / 2 / 3`) takes only
//! them (dgtlrift/cddlc#362): each alternative's decoder checks its literal,
//! so 100000000000 is none of them, as in the other languages, and the
//! encoder writes the literal, as it does a text one.

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "level = uint .bits level-bits\n\
                      level-bits = &( a: 0, b: 2 )\n\
                      offset = -1 / 1";

fn source() -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("src/t.c"))
        .expect("the source")
        .content
}

#[test]
fn each_alternative_takes_only_its_literal() {
    let c = source();
    assert!(
        c.contains("if (nanocbor_get_uint64(&probe, &out->value.Variant2) >= 0 && (out->value.Variant2 == 2ULL)) { *dec = probe; out->tag = LEVEL_BITS_VARIANT2; return NANOCBOR_OK; }"),
        "{c}"
    );
}

#[test]
fn each_alternative_writes_its_literal() {
    let c = source();
    assert!(c.contains("nanocbor_fmt_uint(enc, 2ULL);"), "{c}");
    assert!(c.contains("nanocbor_fmt_int(enc, -1LL);"), "{c}");
    assert!(c.contains("nanocbor_fmt_uint(enc, 1ULL);"), "{c}");
}
