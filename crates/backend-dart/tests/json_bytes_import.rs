//! A JSON file that names `Uint8List` imports `dart:typed_data`, for a
//! choice's or table's byte strings too (RFC 9171's `crc-value = (bstr .size
//! 2) / (bstr .size 4)`, dgtlrift/cddlc#440).

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn assert_imports(src: &str) {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let opts = CodegenOptions {
        format: Format::Json,
        ..CodegenOptions::default()
    };
    let out = DartBackend
        .generate(&lowered.module, &opts)
        .expect("generate");
    let mut named = 0;
    for f in &out.files {
        if f.content.contains("Uint8List") {
            named += 1;
            assert!(
                f.content.contains("import 'dart:typed_data';"),
                "{}: {}",
                f.path,
                f.content
            );
        }
    }
    assert!(named > 0, "no file names Uint8List");
}

#[test]
fn a_choice_of_bytes_imports_typed_data() {
    assert_imports("crc = (bstr .size 2) / (bstr .size 4)\nblk = [n: uint, crc: crc]\n");
}

#[test]
fn a_table_of_bytes_imports_typed_data() {
    assert_imports("tbl = { * tstr => bstr }\n");
}
