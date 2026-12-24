//! Shapes from webdriver-bidi that test values and roundtrip checks get
//! wrong (dgtlrift/cddlc#443).

use std::path::PathBuf;

use backend_java::JavaBackend;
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
    JavaBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Two maps that both take a value with both keys: the second's value
/// decodes as the first, which writes its members in its own order.
const OVERLAP: &str = "msg = shared / remote\nshared = { sharedId: tstr, ? handle: tstr, * tstr => any }\nremote = { handle: tstr, ? sharedId: tstr, * tstr => any }\n";

#[test]
fn an_overlapping_map_compares_its_decoded_value() {
    let g = generate(OVERLAP, Format::Cbor);
    assert!(
        g.contains("Msg once = Msg.decode(original.encode()); assertArrayEquals(once.encode(), Msg.decode(once.encode()).encode());"),
        "{g}"
    );
}

/// A table of `any` in another value has an entry that isn't null, which
/// `Map.of` refuses.
#[test]
fn a_table_entry_is_not_null() {
    let g = generate(
        "cmd = { method: \"close\", params: empty }\nempty = { * tstr => any }\n",
        Format::Cbor,
    );
    assert!(!g.contains(", null))"), "{g}");
    assert!(
        g.contains("new Cmd(\"close\", new Empty(Map.of(\"\", java.util.List.of(1L, \"a\"))))"),
        "{g}"
    );
}
