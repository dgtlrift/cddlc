//! A choice with a named alternative of text or integer literals
//! (`shape = circle / color`, `color = "red" / "blue"`) decodes them
//! (dgtlrift/cddlc#298): a text or integer none of the choice's own literals
//! take goes back to the item's start and on to the named alternatives,
//! instead of failing.

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CppBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

/// The generated decoder of `ty`.
fn decoder<'a>(g: &'a str, ty: &str) -> &'a str {
    let start = g
        .find(&format!(
            "int decode(nanocbor_value_t *dec, {ty} &out, const Callbacks &cb, void *ctx) {{"
        ))
        .expect("the decoder");
    let end = g[start..].find("\n}\n").expect("its end");
    &g[start..start + end]
}

#[test]
fn a_named_alternatives_literals_reach_it() {
    let g = generate("shape = circle / color\ncircle = { r: uint }\ncolor = \"red\" / \"blue\"");
    let d = decoder(&g, "Shape");
    assert!(d.contains("const nanocbor_value_t _item = *dec;"), "{d}");
    // Text, uint and nint each go on to the named alternatives.
    assert_eq!(d.matches("*dec = _item; break;").count(), 3, "{d}");
    assert!(
        !d.contains("return detail::fail(\"one of circle / color\");"),
        "{d}"
    );
    assert!(d.contains("Color v{};"), "{d}");
}

#[test]
fn own_literals_still_match_first() {
    let g = generate("mixed = \"x\" / 7 / level\nlevel = 1 / 2");
    let d = decoder(&g, "Mixed");
    assert!(d.contains("if (sv == std::string_view(\"x\"))"), "{d}");
    assert!(d.contains("if (u == 7u)"), "{d}");
    assert!(d.contains("*dec = _item; break;"), "{d}");
}

#[test]
fn without_a_named_alternative_it_fails_at_once() {
    let g = generate("c = \"a\" / \"b\" / 3");
    let d = decoder(&g, "C");
    assert!(!d.contains("_item"), "{d}");
    assert!(d.contains("return detail::fail("), "{d}");
}
