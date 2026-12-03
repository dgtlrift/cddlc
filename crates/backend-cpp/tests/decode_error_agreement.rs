//! Reference apps that agree on where a decode failed (dgtlrift/cddlc#318):
//! a repeated group's member at its index in the array, a tag's wrong content
//! at the tag, and a type-or-null's error from inside the type.

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "pairs = [+ (name: tstr, value: int)]\n\
                      info = { id: tstr, children: info-list / null }\n\
                      info-list = [* info]\n\
                      stamp = #6.1(uint)\n\
                      event = { at: #6.1(uint) }\n\
                      counters = { name: tstr, * int => uint }";

fn source() -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CppBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn a_group_member_is_at_its_index_in_the_array() {
    let s = source();
    assert!(s.contains(" * 2 + 0), \"tstr\");"), "{s}");
    assert!(s.contains(" * 2 + 1), \"int\");"), "{s}");
}

#[test]
fn a_tags_wrong_content_is_what_was_found() {
    let s = source();
    assert!(s.contains("bool tag_wrong = "), "{s}");
}

#[test]
fn an_other_key_of_another_type_is_an_unknown_member() {
    let s = source();
    assert!(
        s.contains("return detail::fail(\"no other members (Counters)\");"),
        "{s}"
    );
}
