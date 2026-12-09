//! C decode errors that say where and why (dgtlrift/cddlc#164): a decode
//! function that fails records where (the innermost failure wins), and
//! `<prefix>_decode_error` turns it into the path from the root, the offset,
//! the item found and what was expected.

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn file(src: &str, suffix: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with(suffix))
        .unwrap_or_else(|| panic!("{suffix}"))
        .content
}

const SCHEMA: &str = "msg = { id: uint .le 9, at: #6.1(uint), name: tstr }";

#[test]
fn the_header_declares_the_error() {
    let h = file(SCHEMA, "include/t.h");
    assert!(h.contains("} t_decode_error_t;"), "{h}");
    assert!(h.contains("void t_decode_error_reset(void);"), "{h}");
    assert!(
        h.contains("void t_decode_error(const uint8_t *buf, size_t len, t_decode_error_t *err);"),
        "{h}"
    );
}

#[test]
fn each_failure_records_where() {
    let c = file(SCHEMA, "src/t.c");
    assert!(
        c.contains(
            "static int cddlc_fail(const uint8_t *pos, const char *expected, bool constraint) {"
        ),
        "{c}"
    );
    assert!(
        c.contains(
            "const uint8_t *cddlc_p0 = dec->cur, *cddlc_pv = dec->cur, *cddlc_pt = dec->cur;"
        ),
        "{c}"
    );
    // A read nanocbor refuses: at the item it didn't advance past.
    assert!(c.contains("{ cddlc_pv = (&map)->cur; if (nanocbor_get_uint64(&map, &out->id) < 0) return cddlc_fail((&map)->cur, NULL, false); }"), "{c}");
    assert!(
        c.contains("return cddlc_fail((&map)->cur, NULL, false); }"),
        "{c}"
    );
    // A text read too (`if ((nanocbor_get_tstr(...)) < 0)`).
    assert!(
        c.contains("cddlc_pv = (&map)->cur; if ((nanocbor_get_tstr(&map,"),
        "{c}"
    );
    assert!(
        c.contains("return cddlc_fail(cddlc_pt, \"tag 1\", false);"),
        "{c}"
    );
    assert!(
        c.contains("return cddlc_fail(cddlc_pv, \"a value the schema's controls allow\", true);"),
        "{c}"
    );
    assert!(
        c.contains("return cddlc_fail(map.cur, \"no other members\", false);"),
        "{c}"
    );
    assert!(
        c.contains("return cddlc_fail(cddlc_p0, \"a member the map lacks\", false);"),
        "{c}"
    );
    // The encoder is left as it was.
    assert!(
        !c[..c.find("int t_msg_decode(").expect("decode")].contains("cddlc_fail(("),
        "{c}"
    );
}

#[test]
fn the_library_links_the_math_library() {
    let cmake = file(SCHEMA, "CMakeLists.txt");
    assert!(
        cmake.contains("target_link_libraries(t_cbor PUBLIC m)"),
        "{cmake}"
    );
}
