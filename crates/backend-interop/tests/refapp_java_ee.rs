//! The Java reference application for Jakarta EE output (dgtlrift/cddlc#341):
//! the same application as for Java SE, as the generated classes decode and
//! encode CBOR the same way in both flavors; `scripts/refapp-matrix.py` and
//! `scripts/decode-errors.py` build it as the `java-ee` language.

use std::path::PathBuf;

use backend_interop::{generate, InteropLangs};
use cddlc_codegen::{CodegenOptions, JavaFlavor};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str =
    "sensor-reading = { id: uint, value: float32 .le 100.0, ? unit: tstr .size (1..8) }";

fn app(flavor: JavaFlavor) -> String {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("iot.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let langs = InteropLangs {
        java: true,
        ..Default::default()
    };
    let opts = CodegenOptions {
        java_flavor: flavor,
        ..CodegenOptions::default()
    };
    generate(&m, &langs, &opts)
        .into_iter()
        .find(|f| f.path == "iot-interop/java/RefApp.java")
        .expect("the app")
        .content
}

#[test]
fn the_ee_app_is_the_se_app() {
    let ee = app(JavaFlavor::Ee);
    assert!(
        ee.contains("TYPES.put(\"sensor-reading\", new RefAppCodec(iot.SensorReading::decode, v -> ((iot.SensorReading) v).encode()));"),
        "{ee}"
    );
    assert_eq!(ee, app(JavaFlavor::Se));
}
