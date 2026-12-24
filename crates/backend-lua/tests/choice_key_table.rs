//! A table keyed by a choice of integers and text is keyed by the plain value,
//! which Lua compares by value: an integer key is an integer item, or its
//! decimal text in JSON, and integer text is read back as the integer (RFC
//! 9597's `CWT-Claims = { * Claim-Label => any }`, dgtlrift/cddlc#447).

use std::path::PathBuf;

use backend_lua::LuaBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(format: Format) -> String {
    let parsed = parse_cddl(
        "claims = { * label => any }\nlabel = int / text\n",
        PathBuf::from("t.cddl"),
    )
    .expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    LuaBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_choice_key_is_the_plain_value() {
    let cbor = generate(Format::Cbor);
    assert!(
        cbor.contains("if not (math.type(k) == \"integer\" or type(k) == \"string\")"),
        "{cbor}"
    );
    assert!(!cbor.contains("M.Label.validate(k)"), "{cbor}");
    assert!(
        cbor.contains("(math.type(k) == \"integer\" and R.int(k) or k)"),
        "{cbor}"
    );
    assert!(cbor.contains("return type(a) == \"number\""), "{cbor}");
    assert!(cbor.contains("M.Claims.new({ [1] = "), "{cbor}");
    let json = generate(Format::Json);
    assert!(
        json.contains("(math.type(k) == \"integer\" and string.format(\"%d\", k) or k)"),
        "{json}"
    );
    assert!(
        json.contains("(k:match(\"^-?%d+$\") and math.tointeger(tonumber(k))) or k"),
        "{json}"
    );
}
