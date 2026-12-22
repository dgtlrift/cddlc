//! A map with several computed members walks its other entries in wire order
//! (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn py(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("w.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn several_members_get_the_walk() {
    let out = py("m = { * nint => tstr, * uint => uint }");
    assert!(
        out.contains(
            "other_order: list[tuple[str, Any]] = field(default_factory=list, compare=False, repr=False)"
        ),
        "{out}"
    );
    assert!(
        out.contains("def others(self) -> Iterator[tuple[str, Any, Any]]:"),
        "{out}"
    );
    assert!(out.contains("order.append((\"extra_2\", k))"), "{out}");
    assert!(out.contains("from typing import Any, Iterator,"), "{out}");
}

#[test]
fn one_member_does_not() {
    let out = py("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("other_order"), "{out}");
    assert!(!out.contains("def others"), "{out}");
    assert!(!out.contains("Iterator"), "{out}");
}

#[test]
fn names_step_aside() {
    let out = py("m = { others: uint, other_order: uint, * nint => tstr, * uint => uint }");
    assert!(out.contains("def cddlc_others(self)"), "{out}");
    assert!(
        out.contains("cddlc_other_order: list[tuple[str, Any]]"),
        "{out}"
    );
}
