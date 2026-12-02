//! A choice's alternative that's a generic's instance is a type of its own
//! (RFC 9171's `$extension-block /= extension-block-use<6, ...>`).

use std::path::PathBuf;

use cddlc_ir::{lower, TypeDef, TypeRef};
use cddlc_parser::parse_cddl;

#[test]
fn a_generic_alternative_is_instantiated() {
    let src = "block = use<1, uint> / use<2, tstr>\nuse<C, D> = [code: C, data: D]";
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let Some(TypeDef::Enum(e)) = m.get("block") else {
        panic!("{:?}", m.get("block"))
    };
    for v in &e.variants {
        let TypeRef::Named(n) = &v.ty else {
            panic!("{v:?}")
        };
        assert_ne!(n.as_str(), "use", "{v:?}");
        assert!(matches!(m.get(n), Some(TypeDef::Struct(_))), "{n}");
    }
}

/// A generic whose body is a parenthesized type (`emb<I> = (bstr .cbor I) /
/// #6.24(bstr .cbor I)`, RFC 9171's `embedded-cbor`) is that type, as for a
/// rule that isn't generic: it was a map with a `value` member.
#[test]
fn a_parenthesized_generic_is_a_type() {
    let src = "r = { e: emb<uint> }\nemb<I> = (bstr .cbor I) / #6.24(bstr .cbor I)";
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let Some(TypeDef::Struct(r)) = m.get("r") else {
        panic!("{:?}", m.get("r"))
    };
    let TypeRef::Named(n) = &r.fields[0].ty else {
        panic!("{:?}", r.fields[0].ty)
    };
    assert!(matches!(m.get(n), Some(TypeDef::Enum(_))), "{:?}", m.get(n));
}
