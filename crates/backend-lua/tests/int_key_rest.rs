//! A map's other entries keyed by integers, or by a choice of integers and text
//! (COSE's header maps, RFC 9052; dgtlrift/cddlc#181): keys of their own type,
//! and a named member's key told apart from an other entry's by type, so `1`
//! and `"1"` can both be keys.

use std::path::PathBuf;

use backend_lua::LuaBackend;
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
    LuaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn the_entries_are_key_value_pairs() {
    let s = source();
    assert!(
        s.contains(
            "-- @field extra the map's other entries: a list of { key, value } pairs (optional)"
        ),
        "{s}"
    );
    assert!(s.contains("for _, p in ipairs(whole.v) do"), "{s}");
    assert!(s.contains("R.other_key(function() return M.Label.from_raw(p[1]) end, p[2], \"no other members (HeaderMap)\")"), "{s}");
}

#[test]
fn named_members_are_read_by_their_keys_type() {
    let s = source();
    assert!(
        s.contains("local m = R.named_members(whole, \"HeaderMap\", {  }, { 1, 4 })"),
        "{s}"
    );
    assert!(
        s.contains("function R.is_named_key(key, texts, ints)"),
        "{s}"
    );
}
