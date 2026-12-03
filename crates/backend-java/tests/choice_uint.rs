//! A `uint` alternative of a choice above 2^63 is written back unsigned: the
//! choice held its 64 bits in a `Long`, which the encoder wrote as a negative
//! int (`bool / uint`, found by schema-fuzz, dgtlrift/cddlc#322).

use std::path::PathBuf;

use backend_java::JavaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn sources(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    JavaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .filter(|f| f.path.ends_with(".java"))
        .map(|f| f.content)
        .collect()
}

#[test]
fn a_uint_alternative_is_a_long_or_a_big_integer() {
    let s = sources("reading = { ? flag: bool / uint }");
    assert!(s.contains("r -> Cddl.uint(Cddl.asUint(r, "), "{s}");
    // Other alternatives as they were.
    assert!(s.contains("r -> Cddl.asBool(r, "), "{s}");
}
