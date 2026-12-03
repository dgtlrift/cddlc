//! Reference apps that agree on where a decode failed (dgtlrift/cddlc#318):
//! a repeated group's member at its index in the array, a tag's wrong content
//! at the tag, and a type-or-null's error from inside the type.

use std::path::PathBuf;

use backend_python::PythonBackend;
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
    let out = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn a_group_member_is_at_its_index_in_the_array() {
    let s = source();
    assert!(
        s.contains("def _in_group(decode: Any, at: str, base: int)"),
        "{s}"
    );
    assert!(s.contains("_in_group(lambda: "), "{s}");
}

#[test]
fn cbor2_leaves_every_built_in_tag_to_the_schema() {
    // Tag 2 around an int was malformed CBOR to cbor2, not a wrong tag.
    let s = source();
    for t in [0, 1, 2, 3, 4, 5, 258, 1004] {
        assert!(s.contains(&format!("{t}: _raw_tag({t})")), "{t}: {s}");
    }
}

#[test]
fn an_other_key_of_another_type_is_an_unknown_member() {
    let s = source();
    assert!(s.contains("_other_key(lambda: "), "{s}");
    assert!(s.contains("\"no other members ({type_name})\""), "{s}");
}
