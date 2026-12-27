//! Reading CSV into draft-bormann-cbor-cddl-csv's data model
//! (dgtlrift/cddlc#114).
use cddlc_validate::csv::{parse, CsvOptions};
use cddlc_validate::Value;

fn t(s: &str) -> Value {
    Value::Text(s.into())
}

fn rows(text: &str, opts: CsvOptions) -> Value {
    parse(text, opts).unwrap_or_else(|e| panic!("{text:?}: {e}"))
}

#[test]
fn rows_of_text_fields() {
    let v = rows("a,b\n1,2\n", CsvOptions::default());
    assert_eq!(
        v,
        Value::Array(vec![
            Value::Array(vec![t("a"), t("b")]),
            Value::Array(vec![t("1"), t("2")]),
        ])
    );
}

#[test]
fn line_endings_and_the_last_line() {
    let want = Value::Array(vec![Value::Array(vec![t("a")]), Value::Array(vec![t("b")])]);
    // CRLF = [CR] LF, and a last line without one is a row.
    assert_eq!(rows("a\r\nb\r\n", CsvOptions::default()), want);
    assert_eq!(rows("a\nb", CsvOptions::default()), want);
    assert_eq!(rows("", CsvOptions::default()), Value::Array(vec![]));
}

#[test]
fn quoted_and_empty_fields() {
    let v = rows(
        "\"x, y\",\"say \"\"hi\"\"\",\n\"two\nlines\",,\n",
        CsvOptions::default(),
    );
    assert_eq!(
        v,
        Value::Array(vec![
            Value::Array(vec![t("x, y"), t("say \"hi\""), t("")]),
            Value::Array(vec![t("two\nlines"), t(""), t("")]),
        ])
    );
    // Rows may differ in length, as the draft's SID file does.
    let v = rows("range,1700,100\nx\n", CsvOptions::default());
    assert_eq!(
        v,
        Value::Array(vec![
            Value::Array(vec![t("range"), t("1700"), t("100")]),
            Value::Array(vec![t("x")]),
        ])
    );
}

#[test]
fn header_and_numbers() {
    let text = "name,age,id\nLee,7,\"12\"\nKim,-1.5e1,x\n";
    let v = rows(
        text,
        CsvOptions {
            header: true,
            numbers: true,
        },
    );
    assert_eq!(
        v,
        Value::Array(vec![
            // A quoted field stays text.
            Value::Array(vec![t("Lee"), Value::Uint(7), t("12")]),
            Value::Array(vec![t("Kim"), Value::Float(-15.0), t("x")]),
        ])
    );
    // Not numbers: a sign alone, spaces, leading `+` or `.`.
    let v = rows(
        "-, 1,+1,.5,1.2.3\n",
        CsvOptions {
            header: false,
            numbers: true,
        },
    );
    assert_eq!(
        v,
        Value::Array(vec![Value::Array(vec![
            t("-"),
            t(" 1"),
            t("+1"),
            t(".5"),
            t("1.2.3")
        ])])
    );
}

#[test]
fn errors_say_which_line() {
    let e = parse("a\nb\"c\n", CsvOptions::default()).unwrap_err();
    assert_eq!(e.line, 2, "{e}");
    let e = parse("a\n\"open\n", CsvOptions::default()).unwrap_err();
    assert_eq!(e.line, 2, "{e}");
    let e = parse("\"a\"b\n", CsvOptions::default()).unwrap_err();
    assert_eq!(e.line, 1, "{e}");
}
