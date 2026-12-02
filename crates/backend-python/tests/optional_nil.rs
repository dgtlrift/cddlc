//! An optional nil member is a `bool`: True when its null is there
//! (dgtlrift/cddlc#266).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn present_null_is_a_flag() {
    let src = "m = { id: uint, ? gone: nil }\nr = [a: uint, ? b: nil]";
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    let all: String = out.files.iter().map(|f| f.content.as_str()).collect();
    assert!(all.contains("gone: bool = False"), "{all}");
    assert!(all.contains("if self.gone:"), "{all}");
    assert!(all.contains("m[\"gone\"] = None"), "{all}");
    assert!(
        all.contains("f_gone = \"gone\" in raw and _null(raw[\"gone\"], at + \".gone\") is None"),
        "{all}"
    );
    assert!(all.contains("b: bool = False"), "{all}");
}
