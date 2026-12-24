//! RFC 9290's `tag38` (dgtlrift/cddlc#439): a member of a `text .regexp`
//! alias gets test text its pattern takes, and in JSON a boolean decodes as
//! a choice's `bool` alternative.

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// The generated files whose path contains `part`, concatenated.
fn generated(schema: &str, format: Format, part: &str) -> String {
    let parsed = parse_cddl(schema, PathBuf::from("t.cddl")).expect("parse");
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
        .filter(|f| f.path.contains(part))
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_regexp_alias_member_gets_matching_text() {
    let t = generated(
        "rec = [ltag: ltag, n: uint]\nltag = text .regexp \"[a-zA-Z]{1,8}\"\n",
        Format::Cbor,
        "test",
    );
    assert!(t.contains("original.ltag.value.ptr = _ltag_data;"), "{t}");
    assert!(!t.contains("original.ltag.value.len = 0;"), "{t}");
}

#[test]
fn a_json_boolean_decodes_as_the_bool_alternative() {
    let s = generated(
        "dir = &(ltr: false, rtl: true, auto: null)\n",
        Format::Json,
        "src/t.c",
    );
    assert!(
        s.contains("if (cJSON_IsBool(j)) { out->tag = DIR_FALSE;"),
        "{s}"
    );
}
