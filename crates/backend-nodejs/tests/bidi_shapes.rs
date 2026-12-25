//! Shapes from webdriver-bidi that test values and roundtrip checks get
//! wrong (dgtlrift/cddlc#443).

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str, format: Format) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    NodeJsBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A member that's a named type or text is written as the named type when
/// it is one.
#[test]
fn a_choice_of_a_named_type_and_text_tries_the_named_type() {
    let src = "pair = [k: local / tstr, v: local]\nlocal = chan / date\nchan = { type: \"channel\", value: tstr }\ndate = { type: \"date\", value: tstr }\n";
    let g = generate(src, Format::Cbor);
    assert!(
        g.contains("$encodeChoice(val.k, [[encodeLocal, decodeLocal]])"),
        "{g}"
    );
    let g = generate(src, Format::Json);
    assert!(
        g.contains("try { const b = encodeLocal(v); decodeLocal(b);"),
        "{g}"
    );
}

/// Where a deep value's nesting stops, a `T / null` member is null and a
/// choice of records is one that doesn't nest, not `{}`.
#[test]
fn a_cut_off_value_is_filled() {
    let mut src = String::new();
    for i in 0..10 {
        src.push_str(&format!("l{i} = {{ a: l{}, n: uint }}\n", i + 1));
    }
    src.push_str(
        "l10 = { params: info, result: lv }\ninfo = { context: tstr, children: infos / null }\ninfos = [* info]\nlv = chan / arr\nchan = { type: \"channel\", value: tstr }\narr = { type: \"array\", value: [* lv] }\n",
    );
    let g = generate(&src, Format::Cbor);
    assert!(!g.contains("{} as Info"), "{g}");
    assert!(!g.contains("{} as Lv"), "{g}");
    assert!(g.contains("params: { context: '', children: null }"), "{g}");
}
