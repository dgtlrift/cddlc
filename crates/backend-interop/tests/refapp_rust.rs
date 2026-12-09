//! The Rust reference application (dgtlrift/cddlc#164): one file to put in the
//! generated crate as `src/bin/refapp.rs`, reporting what
//! `cddlc_runtime::errors` says of a failed decode.

use std::path::PathBuf;

use backend_interop::{generate, InteropLangs};
use cddlc_codegen::{CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn app(src: &str, format: Format) -> Option<String> {
    let parsed = parse_cddl(src, PathBuf::from("demo.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let langs = InteropLangs {
        rust: true,
        ..Default::default()
    };
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    generate(&m, &langs, &opts)
        .into_iter()
        .find(|f| f.path.ends_with("rust/refapp.rs"))
        .map(|f| f.content)
}

#[test]
fn the_app_reports_where_a_decode_failed() {
    let a = app(
        "msg = { id: uint }\npairs = [* (k: tstr, v: int)]",
        Format::Cbor,
    )
    .expect("the app");
    assert!(
        a.contains("use demo_cbor::cddlc_runtime::errors::{self, DecodeFailure};"),
        "{a}"
    );
    assert!(
        a.contains("\"msg\" => errors::decode::<demo_cbor::Msg>(data)"),
        "{a}"
    );
    // An array of a repeated group has its own functions.
    assert!(
        a.contains("demo_cbor::decode_pairs(&mut d, &mut ())"),
        "{a}"
    );
    assert!(
        a.contains("format!(\"\\\"path\\\":{}\", json_str(&f.path))"),
        "{a}"
    );
    assert!(
        a.contains(
            "const ORDER: &[&str] = &[\n    \"msg\",\n    \"pairs-entry\",\n    \"pairs\",\n];"
        ),
        "{a}"
    );
}

#[test]
fn no_app_for_json() {
    assert!(app("msg = { id: uint }", Format::Json).is_none());
}
