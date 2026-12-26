//! A `float` is any width: minicbor reads a float16 only with its `half`
//! feature, which the crate now has for a `float` as for a `float16`
//! (dgtlrift/cddlc#504). Without it, a float16 from another language failed
//! `expected f64`.

use std::path::PathBuf;

use backend_rust::RustBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn cargo_toml(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("fa.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    RustBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("Cargo.toml"))
        .expect("Cargo.toml")
        .content
}

#[test]
fn a_float_member_turns_on_half() {
    for src in [
        "r = { v: int / float }",
        "r = { v: float }",
        "r = { v: #7.25 }",
    ] {
        let toml = cargo_toml(src);
        assert!(
            toml.contains("features = [\"derive\", \"half\""),
            "{src}\n{toml}"
        );
    }
    let toml = cargo_toml("r = { v: float64 }");
    assert!(!toml.contains("\"half\""), "{toml}");
}
