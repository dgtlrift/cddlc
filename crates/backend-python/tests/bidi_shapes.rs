//! Shapes from webdriver-bidi that test values and roundtrip checks get
//! wrong (dgtlrift/cddlc#443).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    PythonBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A member of an alias with its own range holds the alias's class, and
/// decoding checks the range on its value.
#[test]
fn a_constrained_alias_member_is_its_class() {
    let g = generate(
        "loc = { ? max: (juint .ge 1) }\njuint = 0..9007199254740991\n",
        Format::Cbor,
    );
    assert!(g.contains("original = Loc(max=Juint(value=1))"), "{g}");
    assert!(g.contains("if not (f_max.value >= 1):"), "{g}");
    assert!(!g.contains("if not (f_max >= 1):"), "{g}");
}
