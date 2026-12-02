//! A member named by a Dart reserved word, a name `Object` has, or a key that
//! starts with a digit gets a public Dart field of its own (dgtlrift/cddlc#276):
//! `class_`, `hashCode_`, `m2nd`. The key stays as the schema writes it.

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    DartBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

const SRC: &str = "r = { \"class\": tstr, \"2nd\": uint, hashCode: uint, await: int, name: tstr }";

#[test]
fn fields_are_public_identifiers() {
    for format in [Format::Cbor, Format::Json] {
        let g = generate(SRC, format);
        for field in [
            "final String class_;",
            "final int m2nd;",
            "final int hashCode_;",
            "final int await_;",
            "final String name;",
        ] {
            assert!(g.contains(field), "{format:?}: missing `{field}`:\n{g}");
        }
        for bad in [
            "final String class;",
            "final int _2nd;",
            "final int hashCode;",
        ] {
            assert!(!g.contains(bad), "{format:?}: `{bad}`:\n{g}");
        }
        // The keys are as written.
        for key in ["'class'", "'2nd'", "'hashCode'", "'await'"] {
            assert!(g.contains(key), "{format:?}: missing key {key}:\n{g}");
        }
    }
}
