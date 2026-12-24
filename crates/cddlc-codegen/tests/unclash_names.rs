//! `unclash_type_names`: rules whose names differ only in case or in a `-`
//! (RFC 8727's `iodef-Name` and `iodef-name`, `iodef-format-id` and
//! `iodef-formatid`; RFC 9581's `Etime` and `etime`) get names of their own
//! in every language (dgtlrift/cddlc#437).

use std::path::PathBuf;

use cddlc_codegen::{to_pascal_case, unclash_type_names};
use cddlc_ir::{lower, TypeDef, TypeRef};
use cddlc_parser::parse_cddl;

#[test]
fn the_second_of_a_clash_is_numbered() {
    let src = "r = { a: iodef-Name, b: iodef-name, c: iodef-formatid, d: iodef-format-id }\n\
               iodef-Name = uint\n\
               iodef-name = tstr\n\
               iodef-format-id = bstr\n\
               iodef-formatid = float\n";
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = unclash_type_names(&m);
    let mut seen = std::collections::HashSet::new();
    for name in out.types.keys() {
        assert!(
            seen.insert(to_pascal_case(name).to_lowercase()),
            "{name} clashes"
        );
    }
    // The first written keeps its name; the other is `-2`, used where it was.
    let Some(TypeDef::Struct(r)) = out.get("r") else {
        panic!("{out:?}")
    };
    let tys: Vec<_> = r.fields.iter().map(|f| f.ty.clone()).collect();
    let named = |n: &str| TypeRef::Named(n.into());
    let first = |a: &str, b: &str| {
        let ia = m.types.get_index_of(a).unwrap();
        let ib = m.types.get_index_of(b).unwrap();
        if ia < ib {
            (named(a), named(&format!("{b}-2")))
        } else {
            (named(&format!("{a}-2")), named(b))
        }
    };
    let (a, b) = first("iodef-Name", "iodef-name");
    assert_eq!((tys[0].clone(), tys[1].clone()), (a, b));
    let (d, c) = first("iodef-format-id", "iodef-formatid");
    assert_eq!((tys[2].clone(), tys[3].clone()), (c, d));
}

#[test]
fn no_clash_changes_nothing() {
    let parsed = parse_cddl("r = { a: x }\nx = uint\n", PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    assert_eq!(format!("{:?}", unclash_type_names(&m)), format!("{m:?}"));
}
