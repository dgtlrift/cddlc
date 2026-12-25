//! Several text-keyed members with computed keys (dgtlrift/cddlc#136): the
//! test keys each backend writes, and which maps JSON output takes.

use std::path::PathBuf;

use cddlc_codegen::{check_several_rests, rest_text_key, text_meets, CodegenOptions, Format};
use cddlc_ir::{Constraint, IrModule, TypeDef};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("test.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

const HEADERS: &str = r#"
headers = {
  version: uint
  * (tstr .regexp "x-[a-z]+") => tstr
  + (tstr .size 3) => bool
  + tstr => int
}
"#;

fn json() -> CodegenOptions {
    CodegenOptions {
        format: Format::Json,
        ..CodegenOptions::default()
    }
}

#[test]
fn text_meets_regexp_and_size() {
    let re = [Constraint::Regexp {
        pattern: "x-[a-z]+".into(),
        hook: None,
    }];
    assert!(text_meets("x-ab", &re));
    assert!(!text_meets("x-", &re));
    assert!(!text_meets("yx-ab", &re));
    assert!(text_meets("abc", &[Constraint::SizeExact(3)]));
    assert!(!text_meets("abcd", &[Constraint::SizeExact(3)]));
    let range = [Constraint::SizeRange {
        min: Some(2),
        max: Some(3),
    }];
    assert!(text_meets("ab", &range) && !text_meets("a", &range) && !text_meets("abcd", &range));
}

#[test]
fn each_members_test_keys_go_back_to_it() {
    let m = lower(HEADERS);
    let Some(TypeDef::Struct(s)) = m.get("headers") else {
        panic!("headers: expected a struct")
    };
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    for (i, r) in rests.iter().enumerate() {
        let keys: Vec<String> = (0..3).map(|n| rest_text_key(s, i, n)).collect();
        for k in &keys {
            assert!(text_meets(k, &r.key_constraints), "{i}: {k}");
            assert_ne!(k, "version");
            // No member before it takes it.
            for e in &rests[..i] {
                assert!(
                    !text_meets(k, &e.key_constraints),
                    "{i}: {k} goes to an earlier member"
                );
            }
        }
        // Distinct keys, for several entries.
        assert!(
            keys[0] != keys[1] && keys[1] != keys[2] && keys[0] != keys[2],
            "{keys:?}"
        );
    }
}

#[test]
fn json_takes_several_text_keyed_members() {
    assert!(check_several_rests(&lower(HEADERS), "Test", &json()).is_ok());
}

#[test]
fn json_refuses_several_members_with_a_key_that_isnt_text() {
    let m = lower(r#"m = { * ("a" / "b") => int, * tstr => any }"#);
    let e = check_several_rests(&m, "Test", &json()).expect_err("refused");
    assert!(e.to_string().contains("dgtlrift/cddlc#136"), "{e}");
    // CBOR takes it.
    assert!(check_several_rests(&m, "Test", &CodegenOptions::default()).is_ok());
}
