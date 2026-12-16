//! A record that repeats a member beside an optional or another repeated one:
//! its items are matched to members by type, in order, greedily, with
//! backtracking (dgtlrift/cddlc#134).

use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::{validate, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn errors(m: &IrModule, ty: &str, json: &str) -> Vec<String> {
    let v: serde_json::Value = serde_json::from_str(json).expect("json");
    match validate(m, Some(ty), &Value::from(v)) {
        Ok(()) => Vec::new(),
        Err(es) => es.iter().map(|e| e.to_string()).collect(),
    }
}

// RFC 8990's message-structure, with text for the initiator's address.
const SRC: &str = r#"
message = [kind: uint, session: uint, ? initiator: tstr, * option: option]
option = [code: uint, value: tstr]
three = [? a: tstr, b: tstr, * c: uint]
bounded = [1*2 a: uint, ? s: tstr, * b: uint .le 9]
"#;

#[test]
fn rfc8990_message_structure() {
    let m = lower(SRC);
    for ok in [
        r#"[1, 2]"#,
        r#"[1, 2, "addr"]"#,
        r#"[1, 2, [3, "x"]]"#,
        r#"[1, 2, "addr", [3, "x"], [4, "y"]]"#,
    ] {
        assert_eq!(errors(&m, "message", ok), Vec::<String>::new(), "{ok}");
    }
}

#[test]
fn the_rest_of_the_array_must_still_match() {
    // `a` can't take "x", as `b` would get 1.
    let m = lower(SRC);
    assert!(errors(&m, "three", r#"["x", 1]"#).is_empty());
    assert!(errors(&m, "three", r#"["x", "y", 1, 2]"#).is_empty());
}

#[test]
fn controls_decide_whether_an_item_fits() {
    // `b`'s items are at most 9: 10 is `a`'s second item.
    let m = lower(SRC);
    assert!(errors(&m, "bounded", r#"[1, 10, 3]"#).is_empty());
    assert!(errors(&m, "bounded", r#"[1, "s", 3, 4]"#).is_empty());
    // A third item over 9 fits nothing.
    let e = errors(&m, "bounded", r#"[1, 2, 30]"#);
    assert!(e.iter().any(|e| e.contains("item 2")), "{e:?}");
}

#[test]
fn an_item_no_member_takes_is_reported_where_it_is() {
    let m = lower(SRC);
    let e = errors(&m, "message", r#"[1, 2, "addr", 5]"#);
    assert!(e.iter().any(|e| e.contains("item 3")), "{e:?}");
    let e = errors(&m, "message", r#"[1]"#);
    assert!(e.iter().any(|e| e.contains("at least 2")), "{e:?}");
}
