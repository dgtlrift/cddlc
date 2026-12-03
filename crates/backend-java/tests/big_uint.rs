//! A `uint` above 2^63 (held as a `BigInteger`) is written as a CBOR unsigned
//! integer, not a bignum: the runtime writes CBOR itself, where Jackson's
//! generator wrote `c2 49 00 …` (tag 2), which the schema's `uint` rejects.
//! Found by schema-fuzz with the Java reference application (dgtlrift/cddlc#164).

use std::path::PathBuf;

use backend_java::JavaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn runtime() -> String {
    let parsed = parse_cddl("id = uint", PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    JavaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("Cddl.java"))
        .expect("the runtime")
        .content
}

#[test]
fn integers_past_a_long_are_integer_items() {
    let r = runtime();
    // Up to 2^64 - 1 and down to -2^64: an integer item, its 64-bit pattern.
    assert!(r.contains("head(out, 0, b.longValue());"), "{r}");
    assert!(
        r.contains("head(out, 1, b.negate().subtract(BigInteger.ONE).longValue());"),
        "{r}"
    );
    // Past that, a bignum.
    assert!(r.contains("head(out, 6, b.signum() >= 0 ? 2 : 3);"), "{r}");
    assert!(!r.contains("g.writeNumber(b)"), "{r}");
}

#[test]
fn a_tag_number_is_unsigned_64_bit() {
    let r = runtime();
    assert!(r.contains("head(out, 6, t.tag());"), "{r}");
    assert!(!r.contains("writeTag((int)"), "{r}");
}
