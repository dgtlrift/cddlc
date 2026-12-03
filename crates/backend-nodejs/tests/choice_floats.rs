//! Edge values of a choice of an integer and a float in Node.js
//! (dgtlrift/cddlc#322, found by schema-fuzz): a whole float (`3.0`), `-0.0`
//! and a float too large to be exact stay floats, and float marking decodes
//! what cborg itself would.

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn source(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    NodeJsBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("src/t.ts"))
        .expect("the source file")
        .content
}

const READING: &str =
    "reading = { value: int / float, stamp: #6.1(int / float), ? flag: bool / uint }";

#[test]
fn a_member_choice_of_an_int_and_a_float_marks_floats() {
    let s = source(READING);
    assert!(
        s.contains("tokenizer: new FloatMarkingTokenizer(data)"),
        "{s}"
    );
    assert!(
        s.contains("if (v instanceof CborFloat) return v.value;"),
        "{s}"
    );
    // Without such a choice, cborg decodes as usual.
    let plain = source("reading = { value: float, n: int }");
    assert!(
        !plain.contains("new FloatMarkingTokenizer(data)"),
        "{plain}"
    );
}

#[test]
fn float_marking_keeps_cborgs_defaults() {
    let s = source(READING);
    assert!(
        s.contains(
            "{ strict: false, allowIndefinite: true, allowUndefined: true, allowBigInt: true }"
        ),
        "{s}"
    );
}

#[test]
fn an_integer_is_a_safe_integer_and_never_minus_zero() {
    let s = source(READING);
    assert!(
        s.contains("Number.isSafeInteger(v) && !Object.is(v, -0)"),
        "{s}"
    );
    assert!(!s.contains("Number.isInteger(v)) return BigInt(v)"), "{s}");
}

#[test]
fn a_choices_number_is_written_as_a_float() {
    let s = source(READING);
    assert!(
        s.contains("enc.writeBytes(typeof val.value === \"number\" ? $encodeFloat(val.value) : $encodeItem(val.value));"),
        "{s}"
    );
    assert!(
        s.contains("function $encodeFloat(x: number): Uint8Array"),
        "{s}"
    );
    // A marked float and -0, anywhere in an `any` value.
    assert!(
        s.contains("if (v instanceof CborFloat) return $encodeFloat(v.value);"),
        "{s}"
    );
    assert!(
        s.contains("if (Object.is(v, -0)) return $encodeFloat(-0);"),
        "{s}"
    );
}

#[test]
fn cborgs_names_dont_clash_with_a_schemas() {
    // A schema type named `Type` (reserved_names.cddl) and cborg's `Type`.
    let s = source("Type = { value: int / float }");
    assert!(s.contains("Type as CborgType"), "{s}");
    assert!(s.contains("export interface Type {"), "{s}");
}
