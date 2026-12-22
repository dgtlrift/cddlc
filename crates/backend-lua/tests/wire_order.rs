//! A map with several computed members records its other entries' wire order
//! beside the value, and walks them (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_lua::LuaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn lua(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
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
fn several_members_get_the_walk() {
    let out = lua("m = { * nint => tstr, * uint => uint }");
    assert!(
        out.contains("R.wire_order = setmetatable({}, { __mode = \"k\" })"),
        "{out}"
    );
    assert!(out.contains("R.wire_order[v] = {}"), "{out}");
    assert!(
        out.contains("order[#order + 1] = { \"extra_2\", #v.extra_2 }"),
        "{out}"
    );
    assert!(out.contains("function M.M.other_order(v)"), "{out}");
    assert!(out.contains("function M.M.others(v)"), "{out}");
    assert!(
        out.contains("assert.same(M.M.others(original), M.M.others(decoded))"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = lua("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("R.wire_order[v]"), "{out}");
    assert!(!out.contains(".others(v)"), "{out}");
}
