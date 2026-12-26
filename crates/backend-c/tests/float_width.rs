//! A float is written at the width the CDDL gives it, as the other languages
//! write it: NanoCBOR's own float writers shorten a value that fits (a float64
//! 1.5 becomes a half), which `float64` doesn't allow, with `--dcbor` too
//! (dgtlrift/cddlc#506).

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str, opts: &CodegenOptions) -> String {
    let parsed = parse_cddl(src, PathBuf::from("floats.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CBackend.generate(&m, opts).expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const SRC: &str = "m = { a: float64, b: float32, c: float, d: float16 }";

#[test]
fn floats_keep_their_width() {
    let g = generate(SRC, &CodegenOptions::default());
    assert!(
        g.contains("static inline int cddlc_fmt_float64(nanocbor_encoder_t *enc, double value)"),
        "{g}"
    );
    assert!(
        g.contains("static inline int cddlc_fmt_float32(nanocbor_encoder_t *enc, float value)"),
        "{g}"
    );
    assert!(g.contains("cddlc_fmt_float64(enc, val->a)"), "{g}");
    assert!(g.contains("cddlc_fmt_float32(enc, val->b)"), "{g}");
    assert!(g.contains("cddlc_fmt_float64(enc, val->c)"), "{g}");
    // A float16 is a half when it's exact, which is what the schema asks.
    assert!(g.contains("nanocbor_fmt_float(enc, val->d)"), "{g}");
    assert!(!g.contains("nanocbor_fmt_double"), "{g}");
}

/// With `--dcbor` too: a float64 member takes no shorter float, so a float16
/// there failed to decode in Rust (dgtlrift/cddlc#506).
#[test]
fn dcbor_keeps_the_width() {
    let opts = CodegenOptions {
        dcbor: true,
        ..CodegenOptions::default()
    };
    let g = generate(SRC, &opts);
    assert!(g.contains("cddlc_fmt_float64(enc, val->a)"), "{g}");
    assert!(!g.contains("nanocbor_fmt_double"), "{g}");
}
