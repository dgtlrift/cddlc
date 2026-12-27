//! Reading CBOR diagnostic notation (dgtlrift/cddlc#114).
use cddlc_validate::edn::parse;
use cddlc_validate::Value;

fn ok(text: &str) -> Value {
    parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
}

#[test]
fn integers() {
    assert_eq!(ok("0"), Value::Uint(0));
    assert_eq!(ok("42"), Value::Uint(42));
    assert_eq!(ok("-1"), Value::Int(-1));
    assert_eq!(ok("-0"), Value::Uint(0));
    assert_eq!(ok("0x1f"), Value::Uint(31));
    assert_eq!(ok("0o17"), Value::Uint(15));
    assert_eq!(ok("0b101"), Value::Uint(5));
    assert_eq!(ok("-0x10"), Value::Int(-16));
    assert_eq!(ok("18446744073709551615"), Value::Uint(u64::MAX));
    // An encoding indicator doesn't change an integer.
    assert_eq!(ok("1_0"), Value::Uint(1));
    assert_eq!(ok("1000_2"), Value::Uint(1000));
}

#[test]
fn floats() {
    assert_eq!(ok("1.5"), Value::Float(1.5));
    assert_eq!(ok("-2.5e3"), Value::Float(-2500.0));
    assert_eq!(ok("1e2"), Value::Float(100.0));
    assert_eq!(ok("0x1.8p1"), Value::Float(3.0));
    assert_eq!(ok("Infinity"), Value::Float(f64::INFINITY));
    assert_eq!(ok("-Infinity"), Value::Float(f64::NEG_INFINITY));
    assert!(matches!(ok("NaN"), Value::Float(x) if x.is_nan()));
    // _1, _2, _3: 16, 32 and 64 bits.
    assert_eq!(ok("1.5_1"), Value::SizedFloat(1.5, 16));
    assert_eq!(ok("1.5_2"), Value::SizedFloat(1.5, 32));
    assert_eq!(ok("1.5_3"), Value::SizedFloat(1.5, 64));
    assert_eq!(ok("Infinity_1"), Value::SizedFloat(f64::INFINITY, 16));
}

#[test]
fn strings() {
    assert_eq!(ok(r#""a\"bé""#), Value::Text("a\"bé".into()));
    assert_eq!(ok(r#""a" "b""#), Value::Text("ab".into()));
    assert_eq!(ok("h'0102ff'"), Value::Bytes(vec![1, 2, 0xff]));
    assert_eq!(ok("h'01 02 / two / 03'"), Value::Bytes(vec![1, 2, 3]));
    assert_eq!(ok("h''"), Value::Bytes(vec![]));
    assert_eq!(ok("'hi'"), Value::Bytes(b"hi".to_vec()));
    assert_eq!(ok("b64'AQI'"), Value::Bytes(vec![1, 2]));
    assert_eq!(ok("b64'_-8='"), Value::Bytes(vec![0xff, 0xef]));
    assert_eq!(ok("b32'MZXW6'"), Value::Bytes(b"foo".to_vec()));
    assert_eq!(ok("h32'CPNMU'"), Value::Bytes(b"foo".to_vec()));
    // A byte string among them: bytes.
    assert_eq!(ok(r#"h'01' "a""#), Value::Bytes(vec![1, b'a']));
    // Streamed in chunks.
    assert_eq!(ok(r#"(_ "a", "b")"#), Value::Text("ab".into()));
    assert_eq!(ok("(_ h'01', h'02')"), Value::Bytes(vec![1, 2]));
}

#[test]
fn containers() {
    assert_eq!(
        ok("[1, [2, 3], []]"),
        Value::Array(vec![
            Value::Uint(1),
            Value::Array(vec![Value::Uint(2), Value::Uint(3)]),
            Value::Array(vec![]),
        ])
    );
    assert_eq!(
        ok(r#"{1: h'01', "x": [true, null,],}"#),
        Value::Map(vec![
            (Value::Uint(1), Value::Bytes(vec![1])),
            (
                Value::Text("x".into()),
                Value::Array(vec![Value::Bool(true), Value::Null])
            ),
        ])
    );
    assert_eq!(
        ok("[_ 1, 2]"),
        Value::Array(vec![Value::Uint(1), Value::Uint(2)])
    );
    assert_eq!(ok("{_ }"), Value::Map(vec![]));
}

#[test]
fn tags_simple_values_and_embedded_cbor() {
    assert_eq!(
        ok(r#"0("2013-03-21T20:04:00Z")"#),
        Value::Tag(0, Box::new(Value::Text("2013-03-21T20:04:00Z".into())))
    );
    assert_eq!(
        ok("1(2(h'01'))"),
        Value::Tag(1, Box::new(Value::Tag(2, Box::new(Value::Bytes(vec![1])))))
    );
    assert_eq!(ok("undefined"), Value::Undefined);
    assert_eq!(ok("simple(16)"), Value::Simple(16));
    assert_eq!(ok("simple(21)"), Value::Bool(true));
    // <<1, "a">>: 0x01 then 0x61 0x61.
    assert_eq!(ok(r#"<<1, "a">>"#), Value::Bytes(vec![0x01, 0x61, 0x61]));
    assert_eq!(ok("<<>>"), Value::Bytes(vec![]));
}

#[test]
fn comments() {
    assert_eq!(
        ok("# a reading\n[1, / the second / 2] # done"),
        Value::Array(vec![Value::Uint(1), Value::Uint(2)])
    );
}

#[test]
fn errors_say_where() {
    let e = parse("[1,\n  2,\n  @]").unwrap_err();
    assert_eq!((e.line, e.column), (3, 3), "{e}");
    for bad in [
        "",
        "[1, 2",
        "{1 2}",
        "h'0'",
        "h'zz'",
        "\"open",
        "dt'2020-01-01'",
        "simple(24)",
        "1 2",
        "nul",
        "-1(2)",
        "1.5_7",
    ] {
        assert!(parse(bad).is_err(), "{bad:?} parsed");
    }
}

/// What `cddlc sample --format diag` writes reads back as the same value.
#[test]
fn reads_what_to_diag_writes() {
    let values = [
        Value::Map(vec![
            (Value::Int(-2), Value::Text("urn:dev:".into())),
            (Value::Uint(2), Value::SizedFloat(21.5, 64)),
            (Value::Uint(8), Value::Bytes(vec![0xde, 0xad])),
        ]),
        Value::Array(vec![
            Value::Tag(1, Box::new(Value::Uint(1700000000))),
            Value::Undefined,
            Value::Simple(99),
            Value::Float(0.25),
            Value::SizedFloat(f64::INFINITY, 16),
            Value::Text("quote \" and \\ and \n".into()),
        ]),
    ];
    for v in values {
        let text = cddlc_validate::sample::to_diag(&v);
        assert_eq!(ok(&text), v, "{text}");
    }
}
