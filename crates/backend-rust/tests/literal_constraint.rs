//! A text or byte string other than an alias's literal is a constraint
//! violation in Rust's decode errors, as in every other language
//! (dgtlrift/cddlc#356). minicbor writes a message error as `decode error at
//! position N: <message>`; the runtime reads the message after the first
//! `: `, so `constraint: ` starts it. The generated tests check that.

use std::path::PathBuf;

use backend_rust::RustBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn file(src: &str, suffix: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    RustBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with(suffix))
        .expect(suffix)
        .content
}

const SRC: &str = "sig = b64'AQID'\ntxt = \"abc\"\nn = 5";

#[test]
fn the_runtime_reads_the_message_after_the_position() {
    let s = file(SRC, "src/lib.rs");
    assert!(s.contains("if e.is_message() {"), "{s}");
    assert!(s.contains("e.to_string().split_once(\": \")"), "{s}");
}

#[test]
fn the_tests_decode_another_value_as_a_constraint() {
    let t = file(SRC, "tests/roundtrip.rs");
    assert!(
        t.contains("let e = cddlc_runtime::errors::decode::<Sig>(&[0x40]).unwrap_err();"),
        "{t}"
    );
    assert!(
        t.contains("let e = cddlc_runtime::errors::decode::<Txt>(&[0x60]).unwrap_err();"),
        "{t}"
    );
    assert!(t.contains("assert!(e.constraint, \"{e:?}\");"), "{t}");
    // Only a text or byte-string literal gets one.
    assert!(!t.contains("decode::<N>"), "{t}");
}
