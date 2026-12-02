//! An optional nil member (`? gone: nil`) is absent, or there with the value
//! null (dgtlrift/cddlc#268). `Null?` can't tell the two apart, so it's a
//! `bool`, true when the null is there, as in Python.

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(format: Format) -> String {
    let src = "m = { id: uint, ? gone: nil }\nr = [a: uint, ? b: nil]";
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

#[test]
fn an_optional_nil_is_a_bool() {
    for format in [Format::Cbor, Format::Json] {
        let g = generate(format);
        for line in [
            "final bool gone;",
            "this.gone = false,",
            "final bool b;",
            "this.b = false,",
            "b: a.length > 1,",
            "if (b) {",
        ] {
            assert!(g.contains(line), "{format:?}: missing `{line}`:\n{g}");
        }
        assert!(!g.contains("Null?"), "{format:?}:\n{g}");
    }
    let cbor = generate(Format::Cbor);
    assert!(
        cbor.contains("gone: m.containsKey(CborString('gone')),"),
        "{cbor}"
    );
    assert!(
        cbor.contains("if (gone) CborString('gone'): CborNull(),"),
        "{cbor}"
    );
    let json = generate(Format::Json);
    assert!(json.contains("gone: json.containsKey('gone'),"), "{json}");
    assert!(json.contains("if (gone) 'gone': null,"), "{json}");
}

#[test]
fn the_first_optional_member_has_no_gap_check() {
    let g = generate(Format::Cbor);
    // `r` has one optional member: nothing before it can leave a gap.
    assert!(!g.contains("if (gap)"), "{g}");
}
