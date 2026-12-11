//! The generated types and codec, and the contract's fixtures.
//!
//! cddlc turns senml-record's optional value choice into one struct per
//! alternative, and `SenmlRecord` says which: `SenmlRecord::Alt2` has a numeric
//! `value` (label 2). Members are named after the labels' rules in the schema:
//! `base_name` is bn (-2), `name` is n (0). A `number` member is an enum per
//! member (`SenmlRecordAlt2Value::Float(23.5)`).

#[allow(dead_code, unused_imports, clippy::all)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/coap_device.rs"));
}

pub use generated::*;

use std::path::PathBuf;

/// Decodes all of `bytes`; a failure is the decoder's message: where, what
/// was expected, what was found (dgtlrift/cddlc#164).
pub fn decode<'a, T: minicbor::Decode<'a, ()>>(bytes: &'a [u8]) -> Result<T, String> {
    cddlc_runtime::errors::decode::<T>(bytes).map_err(|e| e.to_string())
}

pub fn encode<T: minicbor::Encode<()>>(v: &T) -> Vec<u8> {
    minicbor::to_vec(v).expect("encoding into a Vec doesn't fail")
}

/// A temperature record: {0: name, 6: time, 2: celsius}.
pub fn temperature(name: &str, celsius: f64, time: i64) -> SenmlRecord {
    SenmlRecord::Alt2(SenmlRecordAlt2 {
        name: Some(name.into()),
        time: Some(SenmlRecordAlt2Time::Int(time)),
        value: SenmlRecordAlt2Value::Float(celsius),
        ..Default::default()
    })
}

/// What the server holds before anything is posted.
pub fn initial_pack() -> SenmlPack {
    vec![SenmlRecord::Alt2(SenmlRecordAlt2 {
        base_name: Some("urn:dev:ow:10e2073a01080063:".into()),
        base_unit: Some("Cel".into()),
        name: Some("temp".into()),
        time: Some(SenmlRecordAlt2Time::Int(0)),
        value: SenmlRecordAlt2Value::Float(21.0),
        ..Default::default()
    })]
}

/// The simulated sensor's nth reading.
pub fn reading(n: i64) -> SenmlPack {
    vec![temperature("temp", 21.0 + (n % 8) as f64 * 0.25, n)]
}

/// A fixture's bytes: from COAP_FIXTURES, or the schema's fixtures.
pub fn fixture(name: &str) -> Vec<u8> {
    let dir = std::env::var_os("COAP_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../schema/fixtures"));
    let path = dir.join(format!("{name}.cbor"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
