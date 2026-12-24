//! A member whose C name is a keyword is `<name>_`, its key on the wire
//! unchanged (RFC 8927's `enum: [+ tstr]`, dgtlrift/cddlc#442).

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generated(schema: &str, format: Format) -> String {
    let parsed = parse_cddl(schema, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    CBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_keyword_member_is_renamed() {
    let g = generated("e = { enum: [+ tstr], default: uint }\n", Format::Cbor);
    assert!(g.contains(" enum_;"), "{g}");
    assert!(g.contains(" default_;"), "{g}");
    assert!(!g.contains(" enum;"), "{g}");
    assert!(g.contains("\"enum\""), "{g}");
}

#[test]
fn its_json_key_is_its_own() {
    let g = generated("e = { enum: [+ tstr] }\n", Format::Json);
    assert!(g.contains("\"enum\""), "{g}");
    assert!(!g.contains(" enum;"), "{g}");
}
