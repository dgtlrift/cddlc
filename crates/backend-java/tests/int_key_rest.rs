//! A map's other entries keyed by integers, or by a choice of integers and text
//! (COSE's header maps, RFC 9052; dgtlrift/cddlc#181): keys of their own type,
//! and a named member's key told apart from an other entry's by type, so `1`
//! and `"1"` can both be keys.

use std::path::PathBuf;

use backend_java::JavaBackend;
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
    JavaBackend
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
    assert!(s.contains("Map<Label, Values> extra"), "{s}");
    assert!(s.contains("Map<Long, Long> extra"), "{s}");
    assert!(
        s.contains("Cddl.otherKey(() -> Label.fromRaw(e.getKey()), e.getValue(), \"no other members (HeaderMap)\")")
            && s.contains("Cddl.step(Cddl.seg(e.getKey()), () -> Values.fromRaw(e.getValue()))"),
        "{s}"
    );
}

#[test]
fn named_members_are_read_by_their_keys_type() {
    let s = source();
    assert!(
        s.contains("Map<String, Object> m = Cddl.namedMembers(whole, \"HeaderMap\", List.<String>of(), List.<Long>of(1L, 4L));"),
        "{s}"
    );
    assert!(s.contains("if (Cddl.isNamedKey(e.getKey(), List.<String>of(\"name\"), List.<Long>of())) continue;"), "{s}");
}

#[test]
fn cbor_is_read_with_its_keys_types_and_without_jackson() {
    let s = source();
    assert!(s.contains("static final class Reader {"), "{s}");
    assert!(s.contains("throw bad(\"duplicate map key \" + k);"), "{s}");
    assert!(!s.contains("CBORParser"), "{s}");
    assert!(!s.contains("jackson-dataformat-cbor"), "{s}");
}
