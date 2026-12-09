//! A map's other entries keyed by integers, or by a choice of integers and text
//! (COSE's header maps, RFC 9052; dgtlrift/cddlc#181): keys of their own type,
//! and a named member's key told apart from an other entry's by type, so `1`
//! and `"1"` can both be keys.

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "header_map = { ? 1 => int / tstr, ? 4 => bstr, * label => values }\n\
                      label = int / tstr\n\
                      values = int / tstr\n\
                      counters = { name: tstr, * int => uint }";

fn source() -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn the_entries_are_keyed_by_the_key_type() {
    let s = source();
    assert!(s.contains("final Map<Label, Values> extra;"), "{s}");
    assert!(s.contains("final Map<int, int> extra;"), "{s}");
    assert!(
        // Each key and value read with its step (dgtlrift/cddlc#164).
        s.contains("_otherKey(e, (k) => Label._fromCborValue(k), 'HeaderMap'): _step(_seg(e.key), () => Values._fromCborValue(e.value))"),
        "{s}"
    );
}

#[test]
fn a_named_members_key_is_told_apart_by_type() {
    let s = source();
    assert!(
        s.contains("(e.key is CborInt && (e.key as CborInt).toBigInt() == BigInt.parse('1'))"),
        "{s}"
    );
    assert!(
        s.contains("(e.key is CborString && e.key.toString() == \"name\")"),
        "{s}"
    );
}
