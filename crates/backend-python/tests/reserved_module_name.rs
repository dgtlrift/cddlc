//! A schema named like a module the generated code imports (`re.cddl`,
//! `json.cddl`, `cbor2.cddl`) gets a module of its own, `re_cddl`, so it
//! doesn't take that module's place (dgtlrift/cddlc#295): `re.py` on the path
//! made `import json`, which imports `re`, fail.

use std::path::PathBuf;

use backend_python::{py_module_name, PythonBackend};
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn paths(file: &str) -> Vec<(String, String)> {
    let parsed = parse_cddl("r = { a: uint }", PathBuf::from(file)).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

#[test]
fn a_standard_modules_name_gets_a_suffix() {
    for (name, module) in [
        ("re", "re_cddl"),
        ("json", "json_cddl"),
        ("types", "types_cddl"),
        ("typing", "typing_cddl"),
        ("cbor2", "cbor2_cddl"),
        ("pytest", "pytest_cddl"),
        ("Struct", "Struct_cddl"),
    ] {
        assert_eq!(py_module_name(name), module, "{name}");
    }
}

#[test]
fn the_list_is_sorted_for_its_search() {
    // A name the list holds near each end, and one between.
    for name in ["abc", "zoneinfo", "json"] {
        assert_eq!(py_module_name(name), format!("{name}_cddl"), "{name}");
    }
}

#[test]
fn other_names_are_unchanged() {
    for (name, module) in [
        ("iot", "iot"),
        ("sensor-reading", "sensor_reading"),
        ("rfc9052", "rfc9052"),
        ("result-schema", "result_schema"),
        ("regex", "regex"),
    ] {
        assert_eq!(py_module_name(name), module, "{name}");
    }
}

#[test]
fn the_files_and_tests_use_it() {
    let f = paths("re.cddl");
    let names: Vec<&str> = f.iter().map(|(p, _)| p.as_str()).collect();
    assert!(names.contains(&"re-cbor/src/re_cddl.py"), "{names:?}");
    assert!(!names.iter().any(|p| p.ends_with("/re.py")), "{names:?}");
    let tests = &f
        .iter()
        .find(|(p, _)| p.contains("/tests/"))
        .expect("the tests")
        .1;
    assert!(tests.contains("from re_cddl import ("), "{tests}");
}
