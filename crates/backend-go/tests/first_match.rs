//! A choice decodes as its first alternative that takes the item: a named
//! one before a primitive that takes the same item is tried first (RFC 9393's
//! `$role /= tag-creator ... /= int / text`, dgtlrift/cddlc#444).

use std::path::PathBuf;

use backend_go::GoBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// `1` is `tc`, `2` is `sc`, any other integer `int`; `"shared"` is the
/// first alternative of `own`, any other text `tstr`.
const ROLE: &str = "role = tc / sc / int / text\ntc = 1\nsc = 2\nown = sh / tstr\nsh = \"shared\"\nroot = [role, own]\n";

/// All generated files, concatenated.
fn generate(format: Format) -> String {
    let parsed = parse_cddl(ROLE, PathBuf::from("role.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    GoBackend
        .generate(&m, &opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

/// In `decoder`'s branch that starts at `branch`, `probe` comes before
/// `primitive`.
fn assert_probed_first(g: &str, decoder: &str, branch: &str, probe: &str, primitive: &str) {
    let d = g
        .find(decoder)
        .unwrap_or_else(|| panic!("no {decoder:?} in:\n{g}"));
    let at = d + g[d..]
        .find(branch)
        .unwrap_or_else(|| panic!("no {branch:?} after {decoder:?} in:\n{g}"));
    let rest = &g[at..];
    let p = rest
        .find(probe)
        .unwrap_or_else(|| panic!("no {probe:?} after {branch:?} in:\n{g}"));
    let q = rest
        .find(primitive)
        .unwrap_or_else(|| panic!("no {primitive:?} after {branch:?} in:\n{g}"));
    assert!(p < q, "{probe:?} isn't before {primitive:?} in:\n{rest}");
}

#[test]
fn an_integer_is_an_earlier_named_alternative() {
    let g = generate(Format::Cbor);
    assert_probed_first(
        &g,
        "func (v *Role) UnmarshalCBOR(data []byte) error {",
        "case kindUint:",
        "var x Tc",
        "RoleKindInt",
    );
}

/// A map whose computed members' values are a choice (`any` in Go), and a
/// tagged alias of it, are compared as encodings: a decoded `any` is the
/// decoder's own type (RFC 9393's `* any-attribute`, dgtlrift/cddlc#444).
#[test]
fn a_choice_valued_rest_compares_encodings() {
    let src = "top = [r, al]\nr = { a: int, * tstr => tstr / int }\nal = #6.100(r)\n";
    let parsed = parse_cddl(src, PathBuf::from("gor.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let g: String = GoBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n");
    for check in [
        "roundtripBytes(t, R{A: int64(0)}, DecodeR)",
        "roundtripBytes(t, Al(R{A: int64(0)}), DecodeAl)",
    ] {
        assert!(g.contains(check), "no {check:?} in:\n{g}");
    }
}
