//! A map with no members (`empty = {}`) compiles under `tsc --strict`: its
//! list of known keys was `[]`, which TypeScript types `never[]`, so
//! `[].includes(key)` was rejected (dgtlrift/cddlc#328).

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn source(src: &str, format: Format) -> String {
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
        .find(|f| f.path.ends_with("src/t.ts"))
        .expect("the source file")
        .content
}

const SCHEMA: &str = "doc = { a: empty }\nempty = {}";

#[test]
fn an_empty_maps_key_list_is_typed() {
    for format in [Format::Json, Format::Cbor] {
        let s = source(SCHEMA, format);
        assert!(
            s.contains("!([] as string[]).includes(key)"),
            "{format:?}: {s}"
        );
        assert!(!s.contains("![].includes(key)"), "{format:?}: {s}");
        // A map with members keeps its plain list.
        assert!(s.contains("![\"a\"].includes(key)"), "{format:?}: {s}");
    }
}

#[test]
fn other_entries_beside_no_members_are_typed_too() {
    let s = source("bag = { * tstr => uint }", Format::Cbor);
    assert!(!s.contains("[].includes(key)"), "{s}");
}
