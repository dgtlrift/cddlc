//! A member named like one of a decoder's own locals (`count`, `length`,
//! `key`, `i`, `reader`, `k`) gets a local of its own, so the code compiles;
//! a map with no other entries has no unreachable `break` after its `throw`
//! (warning CS0162).

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str, opts: &CodegenOptions) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    let out = CSharpBackend
        .generate(&lowered.module, opts)
        .expect("generate");
    out.files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const SCHEMA: &str = "
m = { count: uint, length: int, key: tstr, i: int, reader: int }
a = [ ? count: uint, length: int, reader: int ]
r = [ count: uint, * k: int ]
";

#[test]
fn member_locals_do_not_clash_with_the_decoders_own() {
    let g = generate(SCHEMA, &CodegenOptions::default());
    for local in [
        "ulong m_count = 0",
        "long m_length = 0",
        "string m_key = string.Empty",
        "long m_i = 0",
        "long m_reader = 0",
        "m_k = new List<long>()",
    ] {
        assert!(g.contains(local), "missing `{local}`:\n{g}");
    }
    for clash in [
        "ulong count =",
        "long length =",
        "long reader =",
        "string key =",
    ] {
        assert!(!g.contains(clash), "`{clash}`:\n{g}");
    }
    // The CBOR decoders' own locals are still there.
    assert!(g.contains("var count  = length ?? int.MaxValue;"), "{g}");
}

#[test]
fn json_member_locals_do_not_clash() {
    let opts = CodegenOptions {
        format: cddlc_codegen::Format::Json,
        ..CodegenOptions::default()
    };
    let g = generate(SCHEMA, &opts);
    assert!(g.contains("for (int k = 0; k < reps; k++) m_k.Add("), "{g}");
}

#[test]
fn no_break_after_the_throw_for_another_member() {
    let g = generate("m = { a: int }", &CodegenOptions::default());
    let at = g.find("no other members (M)").expect("the throw");
    let after = &g[at..];
    let next = after.find('}').expect("the switch's end");
    assert!(!after[..next].contains("break;"), "{g}");
}
