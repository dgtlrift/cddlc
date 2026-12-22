//! A map with several computed members records its other entries' wire order
//! (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn several_members_record_the_order() {
    let g = generate("m = { * nint => tstr, * uint => uint }");
    assert!(
        g.contains("    M_OTHER_EXTRA,\n    M_OTHER_EXTRA_2\n} m_other_t;"),
        "{g}"
    );
    // As many places as the members hold together (16 each by default).
    assert!(
        g.contains("struct { m_other_t member; size_t index; } other_order[32];"),
        "{g}"
    );
    assert!(
        g.contains("out->other_order[out->other_order_count].member = M_OTHER_EXTRA_2;"),
        "{g}"
    );
    assert!(
        g.contains("out->other_order[out->other_order_count].index = out->extra_2_count;"),
        "{g}"
    );
    assert!(
        g.contains(
            "assert(decoded.other_order_count == decoded.extra_count + decoded.extra_2_count);"
        ),
        "{g}"
    );
}

#[test]
fn one_member_does_not() {
    let g = generate("m = { a: uint, * tstr => uint }");
    assert!(!g.contains("other_order"), "{g}");
    assert!(!g.contains("m_other_t"), "{g}");
}

#[test]
fn names_step_aside() {
    let g = generate("m = { other_order: uint, * nint => tstr, * uint => uint }\nm-other = uint");
    assert!(g.contains("} m_cddlc_other_t;"), "{g}");
    assert!(g.contains("M_CDDLC_OTHER_EXTRA,"), "{g}");
    assert!(g.contains("cddlc_other_order[32];"), "{g}");
}
