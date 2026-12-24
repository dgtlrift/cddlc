//! JSON: a choice's named `null` alternative is a unit variant, and a type
//! holding an `any` (a `serde_json::Value`) isn't `Ord` (RFC 9594,
//! dgtlrift/cddlc#448, #449).

use std::path::PathBuf;

use backend_rust::RustBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn json(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format: Format::Json,
        ..CodegenOptions::default()
    };
    RustBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_named_null_alternative_is_a_unit_variant() {
    let out = json("s = req / resp\nreq = null\nresp = [+ tstr]\n");
    assert!(out.contains("    Req,\n"), "{out}");
    assert!(!out.contains("Req(Req)"), "{out}");
}

#[test]
fn an_any_alias_is_not_ord() {
    let out = json("e = #6.<T>(any)\nT = uint\n");
    let i = out.find("pub struct E(").expect("the alias");
    let derive = &out[out[..i].rfind("#[derive(").expect("its derive")..i];
    assert!(!derive.contains("Ord"), "{derive}");
}
