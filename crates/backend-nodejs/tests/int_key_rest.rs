//! A map's other entries keyed by integers, or by a choice of integers and text
//! (COSE's header maps, RFC 9052; dgtlrift/cddlc#181): keys of their own type,
//! and a named member's key told apart from an other entry's by type, so `1`
//! and `"1"` can both be keys.

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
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
    NodeJsBackend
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
    assert!(
        s.contains("readonly extra: ReadonlyMap<Label, Values>;"),
        "{s}"
    );
    assert!(
        s.contains("readonly extra: ReadonlyMap<bigint, bigint>;"),
        "{s}"
    );
    // Decoded with the keys cborg read, each converted by its type.
    assert!(
        s.contains(
            "const rest = new Map($entries(m).filter(([key]) => !($isKey(key, [], [1n, 4n])))"
        ),
        "{s}"
    );
    assert!(
        s.contains("$otherKey(() => fromCborLabel(key, at + $seg(key))"),
        "{s}"
    );
}

#[test]
fn named_members_are_read_by_their_keys_type() {
    let s = source();
    assert!(s.contains("$member(m, 1n)"), "{s}");
    assert!(s.contains("$member(m, \"name\")"), "{s}");
    assert!(
        s.contains("Object.defineProperty(o, CDDLC_ENTRIES, { value: entries });"),
        "{s}"
    );
    // A map keyed by integers is read with cborg's useMaps.
    assert!(s.contains("useMaps: true"), "{s}");
}

#[test]
fn each_key_is_written_as_its_type() {
    let s = source();
    assert!(s.contains("enc.writeBytes(encodeLabel(key));"), "{s}");
    assert!(s.contains("enc.int(key);"), "{s}");
}
