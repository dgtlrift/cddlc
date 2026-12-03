//! Reference apps that agree on where a decode failed (dgtlrift/cddlc#318):
//! a repeated group's member at its index in the array, a tag's wrong content
//! at the tag, and a type-or-null's error from inside the type.

use std::path::PathBuf;

use backend_php::PhpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "pairs = [+ (name: tstr, value: int)]\n\
                      info = { id: tstr, children: info-list / null }\n\
                      info-list = [* info]\n\
                      stamp = #6.1(uint)\n\
                      event = { at: #6.1(uint) }";

fn source() -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = PhpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn a_group_member_is_at_its_index_in_the_array() {
    let s = source();
    assert!(
        s.contains("public static function inGroup(int $base, callable $f): mixed"),
        "{s}"
    );
    assert!(s.contains("R::inGroup($j * 2, static fn () => "), "{s}");
}

#[test]
fn a_tags_content_is_at_the_tag() {
    let s = source();
    assert!(s.contains("self::$tagOf[$item->v] = $item;"), "{s}");
}
