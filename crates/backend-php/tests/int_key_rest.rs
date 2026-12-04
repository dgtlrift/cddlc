//! A map's other entries keyed by integers, or by a choice of integers and text
//! (COSE's header maps, RFC 9052; dgtlrift/cddlc#181): keys of their own type,
//! and a named member's key told apart from an other entry's by type, so `1`
//! and `"1"` can both be keys.

use std::path::PathBuf;

use backend_php::PhpBackend;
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
    PhpBackend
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
        s.contains("@param list<array{0: Label, 1: Values}> $extra"),
        "{s}"
    );
    assert!(
        s.contains("foreach (R::asPairs($map, \"HeaderMap\") as [$k, $x]) {"),
        "{s}"
    );
    assert!(
        s.contains(
            "R::otherKey(static fn () => Label::fromRaw($k), $x, \"no other members (HeaderMap)\")"
        ),
        "{s}"
    );
}

#[test]
fn named_members_are_read_by_their_keys_type() {
    let s = source();
    assert!(
        s.contains("$m = R::namedMembers($map, \"HeaderMap\", [], [\"1\", \"4\"]);"),
        "{s}"
    );
    assert!(
        s.contains("public static function isNamedKey(Item $key, array $texts, array $ints): bool"),
        "{s}"
    );
}
