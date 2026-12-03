//! The Node.js reference application (dgtlrift/cddlc#164): emitted with the
//! interop output, knowing every type by its CDDL name, and reporting a
//! `DecodeError`'s path, offset, found, expected and attempts.

use std::path::PathBuf;

use backend_interop::{generate, InteropLangs};
use cddlc_codegen::{CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn files(opts: &CodegenOptions) -> Vec<(String, String)> {
    let src = "sensor-reading = { id: uint, value: float32 }\nstatus = \"ok\" / \"error\"";
    let parsed = parse_cddl(src, PathBuf::from("iot.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let langs = InteropLangs {
        nodejs: true,
        ..InteropLangs::default()
    };
    generate(&m, &langs, opts)
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

#[test]
fn a_node_app_for_cbor() {
    let f = files(&CodegenOptions::default());
    let (_, app) = f
        .iter()
        .find(|(p, _)| p == "iot-interop/nodejs/refapp.ts")
        .expect("refapp.ts");
    assert!(app.contains("import * as lib from \"./iot.js\";"), "{app}");
    assert!(app.contains("\"sensor-reading\": { decode: (b) => lib.decodeSensorReading(b), encode: (v) => lib.encodeSensorReading(v as lib.SensorReading) },"), "{app}");
    assert!(app.contains("if (e instanceof lib.DecodeError) {"), "{app}");
    for k in ["path", "expected", "found", "offset", "attempts"] {
        assert!(app.contains(&format!("error.{k}")), "{k}: {app}");
    }
    assert!(
        app.contains("\"types\", \"decode\", \"roundtrip\", \"batch\""),
        "{app}"
    );
}

#[test]
fn no_node_app_for_json() {
    let f = files(&CodegenOptions {
        format: Format::Json,
        ..CodegenOptions::default()
    });
    assert!(!f.iter().any(|(p, _)| p.ends_with("refapp.ts")));
}
