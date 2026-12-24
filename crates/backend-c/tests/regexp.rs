//! `.regexp` is checked on decode (dgtlrift/cddlc#351): the whole text
//! matches the pattern, as in every other language.

use std::path::PathBuf;

use backend_c::CBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generated(schema: &str) -> String {
    let parsed = parse_cddl(schema, PathBuf::from("re.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .filter(|f| f.path.ends_with("src/re.c") && !f.path.contains("test"))
        .map(|f| f.content)
        .collect()
}

#[test]
fn a_pattern_is_checked() {
    let s = generated(r#"rec = { code: tstr .regexp "[A-Z]{3}-[0-9]+", ? n: uint }"#);
    assert!(s.contains(r#"static bool cddlc_regexp_ok("#), "{s}");
    assert!(s.contains(r#"static bool cddlc_re_"#), "{s}");
    assert!(s.contains(r#"cddlc_re_"#), "{s}");
}

#[test]
fn a_pattern_with_no_table_is_not_checked() {
    // A word boundary: the engine `cddlc validate` uses can't make a table of it.
    let s = generated(r#"rec = { code: tstr .regexp "\\bab\\b" }"#);
    assert!(!s.contains("cddlc_re_"), "{s}");
}

#[test]
fn a_hook_is_called_instead() {
    let s = generated("; @regex-hook is_serial\nserial = tstr .regexp \"[A-Z]{3}-[0-9]+\"\nrec = { code: serial }");
    assert!(s.contains("is_serial("), "{s}");
}

/// A text alias's roundtrip test starts from text its pattern takes, tagged
/// or not: an empty one would fail its own decode (RFC 9165's
/// `#6.1004(text .abnf full-date)`, dgtlrift/cddlc#454).
#[test]
fn an_alias_test_value_matches_its_pattern() {
    let parsed = parse_cddl(
        "d = #6.1004(text .regexp \"[0-9]{4}\")\n",
        PathBuf::from("re.cddl"),
    )
    .expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let test = CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("test_roundtrip.c"))
        .expect("test file")
        .content;
    assert!(test.contains("original.value.ptr = _val_data;"), "{test}");
    assert!(test.contains("original.value.len = 4;"), "{test}");
}

/// A choice of a sized byte string and a choice of one decodes either
/// (RFC 9164's `ip-address-or-prefix`, dgtlrift/cddlc#456): the decoder
/// tries the alias and the choice, and the test fills the first one.
#[test]
fn a_choice_of_an_alias_and_a_choice_decodes_both() {
    let parsed = parse_cddl(
        "o = #6.54(a / [uint, a])\na = bytes .size 16\nw = o / uint\n",
        PathBuf::from("re.cddl"),
    )
    .expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let files = CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files;
    let src = files
        .iter()
        .find(|f| f.path.ends_with("src/re.c"))
        .expect("source")
        .content
        .clone();
    let test = files
        .iter()
        .find(|f| f.path.ends_with("test_roundtrip.c"))
        .expect("test file")
        .content
        .clone();
    assert!(src.contains("re_a_decode(&probe"), "{src}");
    assert!(src.contains("re_o_decode(&probe"), "{src}");
    assert!(test.contains(".value.len = 16;"), "{test}");
}

/// A member that's a choice of named types is written and read as its first
/// named alternative, which holds it, not skipped (RFC 9594's `id: gname /
/// [+ gname]`, dgtlrift/cddlc#448).
#[test]
fn a_choice_member_is_its_first_named_alternative() {
    let parsed = parse_cddl(
        "e = [id: g / [+ g], n: uint]\ng = tstr\n",
        PathBuf::from("re.cddl"),
    )
    .expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let src = CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("src/re.c"))
        .expect("source")
        .content;
    assert!(!src.contains("/* choice encode */"), "{src}");
    assert!(src.contains("re_g_encode(enc, &val->id)"), "{src}");
    assert!(
        src.contains("re_g_decode(&_probe, &out->id, NULL, NULL)"),
        "{src}"
    );
}

/// A choice member whose first alternative is a primitive is written and read
/// as it, the type that holds it, not as a later named alternative (RFC 9321's
/// `aud: text / [* text]`, which gcc rejected as an incompatible pointer).
#[test]
fn a_choice_member_with_a_primitive_first_is_that_primitive() {
    let parsed =
        parse_cddl("e = {? aud: tstr / [* tstr]}\n", PathBuf::from("re.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let src = CBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("src/re.c"))
        .expect("source")
        .content;
    assert!(
        src.contains("nanocbor_put_tstrn(enc, val->aud.ptr, val->aud.len);"),
        "{src}"
    );
    assert!(!src.contains("_array_encode(enc, &val->aud)"), "{src}");
    assert!(!src.contains("_array_decode(&_probe, &out->aud"), "{src}");
}

/// A `bstr` alternative is written as its bytes and decoded from them, and
/// in JSON as base64url text (RFC 9360's `COSE_X509`, dgtlrift/cddlc#450).
#[test]
fn a_bstr_alternative_holds_its_bytes() {
    let gen = |format| {
        let parsed =
            parse_cddl("x = bstr / [2*c: bstr]\n", PathBuf::from("re.cddl")).expect("parse");
        let m = lower(&parsed.value, 16, 64).expect("lower").module;
        let opts = CodegenOptions {
            format,
            ..CodegenOptions::default()
        };
        CBackend
            .generate(&m, &opts)
            .expect("generate")
            .files
            .into_iter()
            .find(|f| f.path.ends_with("src/re.c"))
            .expect("source")
            .content
    };
    let cbor = gen(cddlc_codegen::Format::Cbor);
    assert!(
        cbor.contains("nanocbor_put_bstr(enc, val->value.Bstr.ptr"),
        "{cbor}"
    );
    assert!(
        cbor.contains("nanocbor_get_bstr(&probe, &out->value.Bstr.ptr"),
        "{cbor}"
    );
    let json = gen(cddlc_codegen::Format::Json);
    assert!(
        json.contains("cddlc_b64url_encode(obj->value.Bstr.data"),
        "{json}"
    );
    assert!(json.contains("cddlc_b64url_decode(s, &_bl)"), "{json}");
}
