//! Test values that hold what their types need: RFC 8727's (IODEF) shapes
//! left members empty, and C's roundtrip tests failed to decode them
//! (dgtlrift/cddlc#437).

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

/// All generated files, concatenated.
fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("fills.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| f.content)
        .collect::<Vec<_>>()
        .join("\n")
}

const SRC: &str = "top = [h, r, ind, msg, idref]
byte = #6.22(any)
h = { 1: byte }
idt = text .regexp \"[a-z]+\"
idref = idt
r = { 2: idref }
ind = ia / int
ia = { 3: idref, ? 4: ind }
msg = st / int
st = #6.98(s)
s = [p: pe, u: int]
pe = s2 / int
s2 = { 5: int }
";

fn assert_has(g: &str, line: &str) {
    assert!(g.contains(line), "no {line:?} in:\n{g}");
}

/// RFC 8727's `BYTE`, `#6.22(any)`: the null item, not an empty one.
#[test]
fn an_alias_of_any_member_holds_an_item() {
    assert_has(&generate(SRC), "original.field_1.value.len = 1;");
}

/// RFC 8727's `IDREFType = IDtype`, a `.regexp` text: text it takes, as a
/// member and tested on its own.
#[test]
fn a_plain_alias_of_a_regexp_text_holds_text() {
    let g = generate(SRC);
    assert_has(&g, "original.field_2.value.ptr = _field_2_data;");
    assert_has(&g, "static void test_fills_idref_roundtrip(void) {\n    static idref_t original = {0};\n    static const char _original_text[1] = \"a\";");
}

/// RFC 8727's `Indicator`: the record a pointer alternative points at holds
/// its required members.
#[test]
fn a_pointer_target_holds_its_required_members() {
    assert_has(&generate(SRC), "_target.field_3.value.len = 1;");
}

/// RFC 9052's `COSE_Sign_Tagged = #6.98(COSE_Sign)`: a tagged alias's value is
/// in `value`.
#[test]
fn a_tagged_alias_is_filled_in_its_value() {
    let g = generate(SRC);
    assert_has(&g, "original.value.St.value.p.tag = PE_S2;");
    assert!(!g.contains("original.value.St.p."), "{g}");
}

/// A choice whose first alternative is a pointer holds its first in-place one.
#[test]
fn a_choice_member_takes_an_in_place_alternative() {
    assert_has(&generate(SRC), "original.ind.tag = IND_INT;");
}
