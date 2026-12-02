//! An optional nil member is a `DBNull?`: null when absent, `DBNull.Value`
//! when its null is there (dgtlrift/cddlc#266).

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn source(format: Format) -> String {
    let src = "m = { id: uint, ? gone: nil }\nr = [a: uint, ? b: nil]";
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    let out = CSharpBackend.generate(&m, &opts).expect("generate");
    out.files[1].content.clone()
}

#[test]
fn cbor_present_null() {
    let cs = source(Format::Cbor);
    assert!(cs.contains("public DBNull? Gone { get; set; }"), "{cs}");
    assert!(
        cs.contains("reader.ReadNull(); m_gone = DBNull.Value;"),
        "{cs}"
    );
    assert!(
        cs.contains("reader.ReadNull(); m_b = DBNull.Value;"),
        "{cs}"
    );
}

#[test]
fn json_present_null() {
    let cs = source(Format::Json);
    assert!(
        cs.contains("[JsonConverter(typeof(PresentNullJsonConverter))]"),
        "{cs}"
    );
    assert!(
        cs.contains("public sealed class PresentNullJsonConverter : JsonConverter<DBNull?>"),
        "{cs}"
    );
    assert!(cs.contains("JsonValueKind.Null ? DBNull.Value"), "{cs}");
}
