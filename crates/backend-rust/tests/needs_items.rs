//! A default or test value has the items a repeated member needs, in a
//! nested record too (dgtlrift/cddlc#438).

use std::path::PathBuf;

use backend_rust::RustBackend;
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
    RustBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A record that needs an item, in another record (RFC 8990's
/// `divert-option` in `response-message`, dgtlrift/cddlc#438).
const NESTED: &str = "outer = [a: inner, n: uint]\ninner = [tag: 1, +item: opt]\nopt = [k: 1, v: tstr] / [k: 2, v: uint]\n";

#[test]
fn a_default_has_the_items_it_needs() {
    for format in [Format::Cbor, Format::Json] {
        let g = generate(NESTED, format);
        assert!(g.contains("impl Default for Inner"), "{g}");
        assert!(
            g.contains("item: core::iter::repeat_with(Default::default).take(1).collect(),"),
            "{g}"
        );
    }
}

/// A record matched against its items reads them as JSON values first, which
/// CBOR's byte strings aren't: its JSON tests don't go through CBOR.
#[test]
fn a_matched_record_with_bytes_is_not_tested_through_cbor() {
    let g = generate("m = [k: uint, +o: bstr, ? z: uint]\n", Format::Json);
    assert!(g.contains("// Not through CBOR"), "{g}");
    let g = generate("m = [k: uint, +o: tstr, ? z: uint]\n", Format::Json);
    assert!(!g.contains("// Not through CBOR"), "{g}");
}
