//! A map with several members with computed keys: an entry no named member
//! takes goes to the first of them, in schema order, whose key type it
//! matches and that has room for it (dgtlrift/cddlc#136).

use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::{validate, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn errors(m: &IrModule, ty: &str, entries: Vec<(Value, Value)>) -> Vec<String> {
    match validate(m, Some(ty), &Value::Map(entries)) {
        Ok(()) => Vec::new(),
        Err(es) => es.iter().map(|e| e.to_string()).collect(),
    }
}

fn u(n: u64) -> Value {
    Value::Uint(n)
}

fn i(n: i64) -> Value {
    Value::Int(n)
}

fn t(s: &str) -> Value {
    Value::Text(s.into())
}

// RFC 9581's etime-framework: one base time, then elective and critical
// supplementary information. `uint` keys overlap.
const ETIME: &str = r#"
etime-framework = {
  uint => any
  * (nint/text) => any
  * uint => any
}
nonoverlapping = { ? name: tstr, * nint => tstr, + uint => uint }
"#;

#[test]
fn a_member_with_room_takes_the_entry() {
    let m = lower(ETIME);
    // The first uint fills `uint => any`; the others go on to `* uint`.
    for ok in [
        vec![(u(1), u(0))],
        vec![(u(1), u(0)), (i(-1), t("a")), (t("x"), u(2)), (u(5), u(3))],
        vec![(u(1), u(0)), (u(2), u(1)), (u(3), u(2))],
    ] {
        assert_eq!(
            errors(&m, "etime-framework", ok.clone()),
            Vec::<String>::new(),
            "{ok:?}"
        );
    }
}

#[test]
fn a_member_lacking_its_fewest_entries_is_an_error() {
    let m = lower(ETIME);
    let es = errors(&m, "etime-framework", vec![(i(-1), t("a"))]);
    assert_eq!(es.len(), 1, "{es:?}");
    assert!(
        es[0].contains("'extra'") && es[0].contains("at least 1"),
        "{es:?}"
    );
}

#[test]
fn a_key_no_member_takes_is_an_error() {
    let m = lower(ETIME);
    let es = errors(
        &m,
        "etime-framework",
        vec![(u(1), u(0)), (Value::Bytes(b"k".to_vec()), u(1))],
    );
    assert_eq!(es.len(), 1, "{es:?}");
    assert!(
        es[0].contains("no member with a computed key takes it"),
        "{es:?}"
    );
}

#[test]
fn each_entry_is_checked_against_its_members_value_type() {
    let m = lower(ETIME);
    assert_eq!(
        errors(
            &m,
            "nonoverlapping",
            vec![(t("name"), t("n")), (i(-1), t("a")), (u(1), u(2))]
        ),
        Vec::<String>::new()
    );
    // -1 goes to `* nint => tstr`, which wants text.
    let es = errors(&m, "nonoverlapping", vec![(i(-1), u(1)), (u(1), u(2))]);
    assert_eq!(es.len(), 1, "{es:?}");
    // `+ uint => uint` needs one entry.
    let es = errors(&m, "nonoverlapping", vec![(i(-1), t("a"))]);
    assert_eq!(es.len(), 1, "{es:?}");
    assert!(es[0].contains("'extra_2'"), "{es:?}");
}
