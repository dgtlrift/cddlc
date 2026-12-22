//! A map with several computed members records its other entries' wire order
//! beside the value, and walks them (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_php::PhpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn php(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    PhpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn several_members_get_the_walk() {
    let out = php("m = { * nint => tstr, * uint => uint }");
    assert!(
        out.contains("private static ?\\WeakMap $wireOrder = null;"),
        "{out}"
    );
    assert!(
        out.contains("$order[] = [\"extra2\", count($rest1)];"),
        "{out}"
    );
    assert!(
        out.contains("R::withWireOrder(self::validate(new self("),
        "{out}"
    );
    assert!(out.contains("public function otherOrder(): array"), "{out}");
    assert!(out.contains("public function others(): array"), "{out}");
    assert!(
        out.contains("$this->assertEquals($original->others(), $decoded->others());"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = php("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("withWireOrder(self"), "{out}");
    assert!(!out.contains("function others()"), "{out}");
}
