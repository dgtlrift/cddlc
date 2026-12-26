//! A variant's constructor hides the type of its name inside the choice's
//! class, also where another variant uses that type: `start`'s `COSE_KeySet`
//! variant decodes `COSE_Key`s (dgtlrift/cddlc#445).

use std::path::PathBuf;

use backend_dart::DartBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let lowered = lower(&parsed.value, 16, 64).expect("lower");
    DartBackend
        .generate(&lowered.module, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn another_variant_names_a_hidden_type_through_its_alias() {
    let g = generate("start = key / keyset\nkey = { 1 => int }\nkeyset = [+ key]\n");
    assert!(
        // `+`: counted first (dgtlrift/cddlc#505).
        g.contains(
            "_listOf(_count(v, 1, null, 'Keyset', 'items'), (e) => _StartKey._fromCborMap(_map(e)))"
        ),
        "{g}"
    );
    assert!(
        !g.contains("Start._(\"keyset\", _listOf(v, (e) => Key."),
        "{g}"
    );
}
