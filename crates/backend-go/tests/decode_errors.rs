//! Go decode errors that say where and why (dgtlrift/cddlc#164): a
//! `DecodeError` with a path from the root, the byte offset, the item found and
//! what was expected, as Python's, C#'s and C++'s give.

use std::path::PathBuf;

use backend_go::GoBackend;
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
    GoBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with(".go") && !f.path.ends_with("_test.go"))
        .expect("a source file")
        .content
}

const SCHEMA: &str = "msg = { id: uint, \"a b\": tstr, 1 => bstr, ? at: #6.1(uint) }\n\
                      rec = [name: tstr, n: uint .le 9]\n\
                      list = [* rec]\n";

#[test]
fn the_runtime_has_decode_errors() {
    let g = source(SCHEMA, Format::Cbor);
    for want in [
        "type DecodeError struct {",
        "func (e *DecodeError) Error() string {",
        "func within(seg string, err error) error {",
        "func offsetAt(d []byte, path string) (int, bool) {",
        "func located(d []byte, err error) error {",
        // The items are split here, not by fxamacker, which checks a built-in
        // tag's content and would reject the whole map.
        "func splitMap(r []byte) (map[mapKey]raw, error) {",
    ] {
        assert!(g.contains(want), "{want}\n{g}");
    }
}

#[test]
fn decode_locates_the_error() {
    let g = source(SCHEMA, Format::Cbor);
    assert!(
        g.contains("if err := decodeTop(data, &v); err != nil {\n\t\treturn v, located(data, err)"),
        "{g}"
    );
}

#[test]
fn members_add_their_steps() {
    let g = source(SCHEMA, Format::Cbor);
    // A key as a step: a name, a quoted key, an integer key.
    assert!(g.contains("return within(\".id\", err)"), "{g}");
    assert!(g.contains("return within(\"[\\\"a b\\\"]\", err)"), "{g}");
    assert!(g.contains("return within(\"[1]\", err)"), "{g}");
    // A record's members by index, an array's items by index.
    assert!(
        g.contains("return within(fmt.Sprintf(\"[%d]\", 1), err)"),
        "{g}"
    );
    assert!(
        g.contains("return within(fmt.Sprintf(\"[%d]\", i), err)"),
        "{g}"
    );
}

#[test]
fn missing_and_unknown_members_and_constraints() {
    let g = source(SCHEMA, Format::Cbor);
    assert!(
        g.contains("Expected: \"member 'id' (Msg)\", Found: diag(whole)"),
        "{g}"
    );
    assert!(
        g.contains("Path: \"$\" + pathSeg(k), Expected: \"no other members (Msg)\""),
        "{g}"
    );
    assert!(
        g.contains("return within(\"[1]\", constraintErr(diagValue(v.N), \"value must be <= 9\"))"),
        "{g}"
    );
}

#[test]
fn json_has_no_offsets() {
    let g = source(SCHEMA, Format::Json);
    assert!(g.contains("type DecodeError struct {"), "{g}");
    assert!(g.contains("// located: JSON has no byte offsets."), "{g}");
    assert!(!g.contains("func offsetAt("), "{g}");
}

#[test]
fn a_key_go_cant_hash_is_an_error_not_a_panic() {
    // A byte string, array or map key can't be a Go map's key: splitMap fails
    // the decode instead of panicking on it.
    let g = source(SCHEMA, Format::Cbor);
    assert!(
        g.contains("if err := cbor.Unmarshal(r[p:kEnd], &k); err != nil || !hashable(k) {"),
        "{g}"
    );
    assert!(g.contains("func hashable(k mapKey) (ok bool) {"), "{g}");
}
