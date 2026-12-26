//! An array alternative of a choice is encoded as a typed `List<CborValue>`:
//! its value is `dynamic` there, and an untyped `map` made a `List<dynamic>`,
//! which `CborList` rejected at run time (dgtlrift/cddlc#501).

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn an_array_variant_maps_to_cbor_values() {
    let src = "certs = tstr / [2* tstr]";
    let parsed = parse_cddl(src, PathBuf::from("lv.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let s = DartBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("lib/lv.dart"))
        .expect("the library")
        .content;
    assert!(
        s.contains("case \"variant1\": return CborList((value as dynamic).map<CborValue>((e) => CborString(e)).toList(), tags: tags$);"),
        "{s}"
    );
    assert!(!s.contains(".map((e) => CborString(e))"), "{s}");
}
