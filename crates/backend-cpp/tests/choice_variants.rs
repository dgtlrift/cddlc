//! A member whose type is a choice with a named alternative
//! (`ok: bool / result`) is a `std::variant` of the alternatives, written as
//! the one it holds and read as the first that takes the item; before, it
//! was held as its first alternative only. A choice with an alternative in a
//! cycle keeps its first alternative (it's boxed).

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

#[test]
fn named_alternatives_make_a_variant() {
    let g = generate(
        "step = { ok: bool / result, b: result / null }\nresult = [code: int, text: tstr]",
    );
    assert!(g.contains("std::variant<bool, Result> ok{};"), "{g}");
    assert!(
        g.contains("std::variant<Result, std::monostate> b{};"),
        "{g}"
    );
    assert!(
        g.contains("else if (const auto *_c = std::get_if<Result>(&val.ok)) {"),
        "{g}"
    );
    assert!(
        g.contains("if (decode(&_probe, _alt, cb, ctx) >= 0) {"),
        "{g}"
    );
    assert!(
        g.contains("else detail::attempt(_attempts, \"result\", _depth);"),
        "{g}"
    );
    assert!(
        g.contains("return detail::fail(\"one of bool / result\", false, std::move(_attempts));"),
        "{g}"
    );
}

#[test]
fn a_recursive_alternative_keeps_the_first() {
    let g = generate("info = { name: tstr, ? children: info-list / null }\ninfo-list = [* info]");
    assert!(!g.contains("std::variant<InfoList"), "{g}");
}
