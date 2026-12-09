//! Java decode errors that say where and why (dgtlrift/cddlc#164): a
//! `Cddl.DecodeError` with the path from the root, the byte offset, the item
//! found and what was expected, as the other languages' give.

use std::path::PathBuf;

use backend_java::JavaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "msg = { id: uint, \"a b\": tstr, 1 => bstr, ? n: uint .le 9, list: [* uint], tbl: { * int => tstr } }\n\
                      rec = [name: tstr, n: uint .le 9]\n\
                      pairs = [* (k: tstr, v: int)]";

fn sources() -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    JavaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .filter(|f| f.path.ends_with(".java"))
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn the_runtime_has_a_decode_error() {
    let s = sources();
    assert!(
        s.contains("public static final class DecodeError extends IllegalArgumentException {"),
        "{s}"
    );
    assert!(
        s.contains("public static <T> T step(String step, java.util.function.Supplier<T> f) {"),
        "{s}"
    );
    assert!(
        s.contains("static Integer offsetAt(byte[] data, String path) {"),
        "{s}"
    );
    assert!(
        s.contains("public static String floatText(double f) {"),
        "{s}"
    );
}

#[test]
fn a_member_is_read_a_step_down() {
    let s = sources();
    // A missing member is an error at the map; its value's, at the member.
    assert!(
        s.contains("Object r_f_id = Cddl.required(m, \"id\", \"Msg\");"),
        "{s}"
    );
    assert!(
        s.contains("Cddl.step(\".id\", () -> Cddl.asUint(r_f_id, "),
        "{s}"
    );
    assert!(s.contains("Cddl.step(\"[\\\"a b\\\"]\", () -> "), "{s}");
    assert!(s.contains("Cddl.step(\"[1]\", () -> "), "{s}");
    // Other keys: the first one is an error at it, by type.
    assert!(s.contains("Cddl.onlyNamed(raw, \"Msg\", List.<String>of(\"id\", \"a b\", \"n\", \"list\", \"tbl\"), List.<Long>of(1L));"), "{s}");
}

#[test]
fn items_entries_and_record_members_have_their_steps() {
    let s = sources();
    assert!(
        s.contains("out.add(Cddl.step(\"[\" + j + \"]\", () -> "),
        "{s}"
    );
    assert!(
        s.contains(
            "Cddl.asRawMap(raw, \"MsgTbl\").entrySet()) out.put(Cddl.step(Cddl.seg(e.getKey())"
        ),
        "{s}"
    );
    assert!(
        s.contains("Cddl.step(\"[\" + (0) + \"]\", () -> Cddl.asText(a.get(0), "),
        "{s}"
    );
    // A repeated group's member is at its index in the array.
    assert!(s.contains("out.add(Cddl.inGroup(j, () -> "), "{s}");
}

#[test]
fn a_broken_constraint_is_at_its_member() {
    let s = sources();
    assert!(
        s.contains("throw Cddl.violated(\".n\", \"value must be <= 9\", this.n);"),
        "{s}"
    );
    assert!(
        s.contains("throw Cddl.violated(\"[1]\", \"value must be <= 9\", this.n);"),
        "{s}"
    );
}

#[test]
fn decode_finds_the_offset() {
    let s = sources();
    assert!(
        s.contains("return Cddl.decodeAs(data, Msg::fromRaw);"),
        "{s}"
    );
}
