//! The Python reference app, interop harness and random values import the
//! schema's module by the name the Python backend gives it: `re_cddl` for
//! `re.cddl` (dgtlrift/cddlc#295).

use std::path::PathBuf;

use backend_interop::{generate, values, InteropLangs};
use cddlc_codegen::CodegenOptions;
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn every_python_file_imports_the_renamed_module() {
    let parsed = parse_cddl("r = { a: uint }", PathBuf::from("re.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let files = generate(
        &m,
        &InteropLangs {
            python: true,
            ..Default::default()
        },
        &CodegenOptions::default(),
    );
    let get = |end: &str| {
        files
            .iter()
            .find(|f| f.path.ends_with(end))
            .unwrap_or_else(|| panic!("{end}"))
            .content
            .clone()
    };
    let app = get("python/refapp.py");
    assert!(app.contains("import re_cddl as lib"), "{app}");
    let harness = get("python/test_interop.py");
    assert!(harness.contains("from re_cddl import ("), "{harness}");
    assert!(!harness.contains("from re import"), "{harness}");

    let vals = values::python_module(&m, &[], &[]);
    assert!(vals.contains("import re_cddl as lib"), "{vals}");
}
