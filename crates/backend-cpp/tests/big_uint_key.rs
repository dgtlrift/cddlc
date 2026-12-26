//! A uint map key past INT64_MAX (RFC 9581's etime keys take any uint) is read
//! unsigned, not as an int64, which failed the whole map (dgtlrift/cddlc#503).
//! A text key doesn't match it: such a key has no text.

use std::path::PathBuf;

use backend_cpp::CppBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn generate(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CppBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn a_big_uint_key_is_read_unsigned() {
    let g = generate("r = { 18446744073709551615: int, ? \"\": int, * uint => tstr }");
    assert!(g.contains("nanocbor_get_uint64(&map, &key_uint)"), "{g}");
    assert!(
        g.contains("if (key_is_big && key_uint == 18446744073709551615ULL) {"),
        "{g}"
    );
    assert!(g.contains("!key_is_int && !key_is_big && key"), "{g}");
}
