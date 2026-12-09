//! The Dart reference application (dgtlrift/cddlc#164): one file to put in the
//! generated package as `bin/refapp.dart`, reporting what `DecodeError` says
//! of a failed decode.

use std::path::PathBuf;

use backend_interop::{generate, InteropLangs};
use cddlc_codegen::{CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "msg = { id: uint }\npairs = [* (k: tstr, v: int)]\nlist = [* uint]";

fn app(format: Format) -> Option<String> {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("demo.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let langs = InteropLangs {
        dart: true,
        ..Default::default()
    };
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    generate(&m, &langs, &opts)
        .into_iter()
        .find(|f| f.path.ends_with("dart/refapp.dart"))
        .map(|f| f.content)
}

#[test]
fn the_app_reports_where_a_decode_failed() {
    let a = app(Format::Cbor).expect("the app");
    assert!(
        a.contains("import 'package:demo_cbor/demo.dart' as lib;"),
        "{a}"
    );
    assert!(
        a.contains("\"msg\": ((b) => lib.Msg.decode(b), (v) => (v as lib.Msg).encode()),"),
        "{a}"
    );
    // A typedef decodes and encodes with functions; `list` is renamed, as it
    // would hide Dart's List (#222).
    assert!(a.contains("lib.decodePairs(b)"), "{a}");
    assert!(a.contains("lib.decodeDemoList(b)"), "{a}");
    assert!(a.contains("} on lib.DecodeError catch (e) {"), "{a}");
    assert!(a.contains("'path': e.path,"), "{a}");
    assert!(
        a.contains("const order = <String>[\n  \"msg\",\n  \"pairs-entry\",\n  \"pairs\",\n  \"list\",\n];"),
        "{a}"
    );
}

#[test]
fn no_app_for_json() {
    assert!(app(Format::Json).is_none());
}
