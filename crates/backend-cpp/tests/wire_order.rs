//! A map with several computed members records its other entries' wire order
//! (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{AllocStrategy, Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str, opts: &CodegenOptions) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CppBackend.generate(&m, opts).expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

const SRC: &str = "m = { * nint => tstr, * uint => uint }";

#[test]
fn several_members_record_the_order() {
    let g = generate(SRC, &CodegenOptions::default());
    assert!(
        g.contains("enum class Other : std::uint8_t { Extra, Extra2 };"),
        "{g}"
    );
    assert!(
        g.contains("struct OtherPlace { Other member; std::size_t index; };"),
        "{g}"
    );
    assert!(
        g.contains("std::array<OtherPlace, 32> other_order{};"),
        "{g}"
    );
    assert!(
        g.contains(
            "out.other_order[out.other_order_count++] = {M::Other::Extra2, out.extra_2_count};"
        ),
        "{g}"
    );
    // Equality leaves the order out.
    assert!(!g.contains("other_order == o.other_order"), "{g}");
    assert!(!g.contains("other_order_count == o."), "{g}");
    assert!(
        g.contains(
            "assert(decoded.other_order_count == decoded.extra_count + decoded.extra_2_count);"
        ),
        "{g}"
    );
}

#[test]
fn heap_holds_any_number() {
    let opts = CodegenOptions {
        alloc: AllocStrategy::Heap,
        ..CodegenOptions::default()
    };
    let g = generate(SRC, &opts);
    assert!(g.contains("std::vector<OtherPlace> other_order{};"), "{g}");
    assert!(
        g.contains("out.other_order.push_back({M::Other::Extra2, out.extra_2.size()});"),
        "{g}"
    );
}

#[test]
fn one_member_does_not() {
    let g = generate(
        "m = { a: uint, * tstr => uint }",
        &CodegenOptions::default(),
    );
    assert!(!g.contains("other_order"), "{g}");
    assert!(!g.contains("OtherPlace"), "{g}");
}

#[test]
fn names_step_aside() {
    let g = generate(
        "m = { other_order: uint, * nint => tstr, * uint => uint }\nother = uint",
        &CodegenOptions::default(),
    );
    assert!(g.contains("enum class CddlcOther : std::uint8_t"), "{g}");
    assert!(g.contains("cddlc_other_order{};"), "{g}");
}
