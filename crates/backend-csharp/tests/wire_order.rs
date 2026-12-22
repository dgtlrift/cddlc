//! A map with several computed members records its other entries' wire order
//! and walks them (dgtlrift/cddlc#136).

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn cs(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    CSharpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .iter()
        .map(|f| f.content.as_str())
        .collect()
}

#[test]
fn several_members_get_the_walk() {
    let out = cs("m = { * nint => tstr, * uint => uint }");
    assert!(
        out.contains("public enum OtherMember { Extra, Extra2 }"),
        "{out}"
    );
    assert!(
        out.contains("public sealed record Other(OtherMember Member, object Key, object? Value);"),
        "{out}"
    );
    assert!(
        out.contains(
            "public List<(OtherMember Member, object Key)> OtherOrder { get; set; } = new();"
        ),
        "{out}"
    );
    assert!(out.contains("public List<Other> Others()"), "{out}");
    assert!(
        out.contains("order.Add((OtherMember.Extra2, k1));"),
        "{out}"
    );
    assert!(out.contains("OtherOrder = order,"), "{out}");
    assert!(
        out.contains("Assert.Equal(decoded.Others().Count, decoded.OtherOrder.Count);"),
        "{out}"
    );
}

#[test]
fn one_member_does_not() {
    let out = cs("m = { a: uint, * tstr => uint }");
    assert!(!out.contains("OtherOrder"), "{out}");
    assert!(!out.contains("Others()"), "{out}");
}

#[test]
fn names_step_aside() {
    let out = cs("m = { others: uint, other-order: uint, a: other, * nint => tstr, * uint => uint }\nother = uint");
    assert!(out.contains("public sealed record CddlcOther("), "{out}");
    assert!(out.contains("public enum OtherMember {"), "{out}");
    assert!(out.contains("CddlcOtherOrder { get; set; }"), "{out}");
    assert!(
        out.contains("public List<CddlcOther> CddlcOthers()"),
        "{out}"
    );
}
