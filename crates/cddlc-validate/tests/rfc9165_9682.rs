//! `cddlc validate` and `cddlc sample` with `.abnf` / `.abnfb` (RFC 9165) and
//! tag numbers given as types (RFC 9682) (dgtlrift/cddlc#137).

use std::path::PathBuf;

use cddlc_ir::IrModule;
use cddlc_validate::sample::{sample, SampleOptions};
use cddlc_validate::{validate_from, Source, Value};

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn errors(m: &IrModule, ty: &str, v: &Value, source: Source) -> Vec<String> {
    match validate_from(m, Some(ty), v, source) {
        Ok(()) => vec![],
        Err(e) => e.into_iter().map(|e| e.to_string()).collect(),
    }
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

/// RFC 9165 Figure 5, with the core rule it needs.
const DATES: &str = "start = [Tag1004, Tag0]
Tag1004 = #6.1004(text .abnf full-date)
Tag0 = #6.0(text .abnf date-time)
full-date = \"full-date\" .cat rfc3339
date-time = \"date-time\" .cat rfc3339
rfc3339 = '
   date-fullyear   = 4DIGIT
   date-month      = 2DIGIT  ; 01-12
   date-mday       = 2DIGIT
   time-hour       = 2DIGIT  ; 00-23
   time-minute     = 2DIGIT  ; 00-59
   time-second     = 2DIGIT
   time-secfrac    = \".\" 1*DIGIT
   time-numoffset  = (\"+\" / \"-\") time-hour \":\" time-minute
   time-offset     = \"Z\" / time-numoffset
   partial-time    = time-hour \":\" time-minute \":\" time-second
                     [time-secfrac]
   full-date       = date-fullyear \"-\" date-month \"-\" date-mday
   full-time       = partial-time time-offset
   date-time       = full-date \"T\" full-time
' .det rfc5234-core
rfc5234-core = '
   DIGIT          =  %x30-39 ; 0-9
'
";

#[test]
fn dates_by_their_abnf() {
    let m = lower(DATES);
    let v = |d: &str, t: &str| {
        Value::Array(vec![
            Value::Tag(1004, Box::new(text(d))),
            Value::Tag(0, Box::new(text(t))),
        ])
    };
    assert!(errors(
        &m,
        "start",
        &v("2024-02-29", "2024-02-29T12:00:00.5+01:00"),
        Source::Cbor
    )
    .is_empty());
    let e = errors(
        &m,
        "start",
        &v("2024-2-29", "2024-02-29 12:00:00Z"),
        Source::Cbor,
    );
    assert_eq!(e.len(), 2, "{e:?}");
    assert!(
        e[0].contains("doesn't match the .abnf grammar (full-date)"),
        "{e:?}"
    );
    // One message per failure, though a regular expression came with it.
    assert!(!e.iter().any(|m| m.contains("regexp")), "{e:?}");
}

#[test]
fn oids_by_their_abnfb() {
    let m = lower(
        "oid = bytes .abnfb (\"oid\" .det cbor-tags-oid)
cbor-tags-oid = '
  oid = 1*arc
  roid = *arc
  arc = [nlsb] %x00-7f
  nlsb = %x81-ff *%x80-ff
'
",
    );
    let ok = Value::Bytes(vec![0x2b, 0x06, 0x01, 0x81, 0x02]);
    assert!(errors(&m, "oid", &ok, Source::Cbor).is_empty());
    let bad = Value::Bytes(vec![0x2b, 0x81]);
    assert_eq!(errors(&m, "oid", &bad, Source::Cbor).len(), 1);
    let s = sample(&m, Some("oid"), SampleOptions::default()).expect("sample");
    assert!(errors(&m, "oid", &s, Source::Cbor).is_empty(), "{s:?}");
}

#[test]
fn tag_number_ranges() {
    let m = lower("ct = #6.<n>(bstr)\nn = 1668546817..1668612095\n");
    let tagged = |n: u64, v: Value| Value::Tag(n, Box::new(v));
    let bytes = Value::Bytes(vec![0]);
    assert!(errors(&m, "ct", &tagged(1668546817, bytes.clone()), Source::Cbor).is_empty());
    let e = errors(&m, "ct", &tagged(1, bytes.clone()), Source::Cbor);
    assert!(
        e[0].contains("expected a CBOR tag numbered 1668546817..1668612095, found tag 1"),
        "{e:?}"
    );
    let e = errors(&m, "ct", &tagged(1668546818, text("x")), Source::Cbor);
    assert!(e[0].contains("expected bstr"), "{e:?}");
    assert!(
        !errors(&m, "ct", &bytes, Source::Cbor).is_empty(),
        "CBOR needs the tag"
    );
    // JSON has no tags: the content alone, still checked.
    assert!(errors(&m, "ct", &bytes, Source::Json).is_empty());
    assert!(!errors(&m, "ct", &Value::Uint(1), Source::Json).is_empty());
    for seed in 1..=5 {
        let opts = SampleOptions {
            seed: Some(seed),
            ..SampleOptions::default()
        };
        let s = sample(&m, Some("ct"), opts).expect("sample");
        assert!(errors(&m, "ct", &s, Source::Cbor).is_empty(), "{s:?}");
    }
}
