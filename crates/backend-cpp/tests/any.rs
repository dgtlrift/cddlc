//! `any` holds the encoded data item in C++ (dgtlrift/cddlc#178).

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str, opts: &CodegenOptions) -> String {
    let parsed = parse_cddl(src, PathBuf::from("any.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CppBackend.generate(&m, opts).expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const SRC: &str = "hdr = { alg: int, ? extra: any }\nvalue = int / tstr / any";

#[test]
fn a_member_reads_and_writes_the_whole_item() {
    let g = generate(SRC, &CodegenOptions::default());
    assert!(
        g.contains("std::optional<std::string_view> extra{};"),
        "{g}"
    );
    assert!(g.contains("nanocbor_get_subcbor("), "{g}");
    assert!(
        g.contains("inline int cddlc_put_item(nanocbor_encoder_t *enc, std::string_view item) {"),
        "{g}"
    );
}

#[test]
fn an_any_alternative_takes_what_the_others_dont() {
    let g = generate(SRC, &CodegenOptions::default());
    assert!(g.contains("const nanocbor_value_t _start = *dec;"), "{g}");
    assert!(g.contains("goto cddlc_any;"), "{g}");
    assert!(g.contains("cddlc_any:\n    *dec = _start;"), "{g}");
    assert!(
        g.contains(
            "if (cddlc_put_item(enc, std::get<std::string_view>(val.value)) < 0) return -1;"
        ),
        "{g}"
    );
    // Its test value is an item no other alternative takes.
    assert!(
        g.contains(r#"Value::make_Any(std::string_view("\xf5", 1))"#),
        "{g}"
    );
}

#[test]
fn no_helper_without_any() {
    let g = generate("r = { a: bstr }", &CodegenOptions::default());
    assert!(!g.contains("cddlc_put_item"), "{g}");
}

#[test]
fn json_holds_any_json_value() {
    let g = generate(
        SRC,
        &CodegenOptions {
            format: Format::Json,
            ..CodegenOptions::default()
        },
    );
    assert!(g.contains("std::optional<nlohmann::json> extra{};"), "{g}");
}

/// A choice whose first alternative is `any`, inside another choice: its test
/// value is the CBOR null item, not an empty one, which no decoder takes
/// (RFC 9393's `signed-coswid1`, dgtlrift/cddlc#444).
#[test]
fn an_any_first_choice_tests_with_an_item() {
    let g = generate(
        "outer = inner / #6.100(inner)\ninner = any / int\n",
        &CodegenOptions::default(),
    );
    assert!(
        g.contains(r#"Outer::make_Inner(Inner::make_Any({"\xf6", 1}))"#),
        "{g}"
    );
}

/// A struct test's values are on the heap: fixed-capacity arrays can make a
/// type larger than a stack (RFC 8727's `Incident.iodef: Discovery` is 23 MB,
/// dgtlrift/cddlc#437).
#[test]
fn a_struct_test_value_is_on_the_heap() {
    let g = generate("r = { a: [* int] }", &CodegenOptions::default());
    for line in [
        "auto original_p = std::make_unique<R>(); R &original = *original_p;",
        "auto decoded_p = std::make_unique<R>(); R &decoded = *decoded_p;",
        "#include <memory>",
    ] {
        assert!(g.contains(line), "no {line:?} in:\n{g}");
    }
}
