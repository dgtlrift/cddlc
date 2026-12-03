//! String literals as RFC 9682 §2 updates them, `b64'...'` and `h'...'`, and
//! `#7.<type>` (RFC 9682 §3.2) (dgtlrift/cddlc#137).

use std::path::PathBuf;

use cddlc_parser::{parse_cddl, RuleKind, Type2, Value};

fn parse(src: &str) -> Result<Type2, String> {
    let m = parse_cddl(src, PathBuf::from("t.cddl"))
        .map_err(|e| e.to_string())?
        .value;
    match &m.rules[0].node.kind {
        RuleKind::Type { ty, .. } => Ok(ty.node.choices[0].node.base.node.clone()),
        other => panic!("{other:?}"),
    }
}

fn text(src: &str) -> String {
    match parse(src) {
        Ok(Type2::Value(Value::Text(t))) => t,
        other => panic!("{src}: {other:?}"),
    }
}

fn bytes(src: &str) -> Vec<u8> {
    match parse(src) {
        Ok(Type2::Value(Value::Bytes(b))) => b,
        other => panic!("{src}: {other:?}"),
    }
}

fn error(src: &str) -> String {
    match parse(src) {
        Err(e) => e,
        Ok(t) => panic!("{src} parsed as {t:?}"),
    }
}

/// RFC 9682 Figure 5: six spellings of one string, three text and three bytes.
#[test]
fn figure_5_strings_are_the_same() {
    let want = "Domino's \u{1F073} + \u{2318}";
    assert_eq!(text(r#"a = "D\u{6f}mino's \u{1F073} + \u{2318}""#), want);
    assert_eq!(text(r#"b = "Domino's 🁳 + ⌘""#), want);
    assert_eq!(text("c = \"Domino's \u{1F073} + \u{2318}\""), want);
    assert_eq!(
        bytes(r#"x = 'D\u{6f}mino\u{27}s \u{1F073} + \u{2318}'"#),
        want.as_bytes()
    );
    assert_eq!(bytes(r#"y = 'Domino\'s 🁳 + ⌘'"#), want.as_bytes());
    assert_eq!(
        bytes("z = 'Domino\\'s \u{1F073} + \u{2318}'"),
        want.as_bytes()
    );
}

#[test]
fn json_escapes_decode() {
    assert_eq!(
        text(r#"t = "q\" s\/ b\\ \b\f\n\r\t""#),
        "q\" s/ b\\ \u{8}\u{c}\n\r\t"
    );
    assert_eq!(text(r#"t = "\u{0}\u{000041}\u{10FFFF}""#), "\0A\u{10FFFF}");
}

#[test]
fn bad_escapes_are_errors() {
    for (src, why) in [
        (r#"t = "\q""#, "an escape"),
        (r#"t = "\'""#, "an escape"), // only in a byte string
        (r#"t = "\uD83C here""#, "low surrogate"),
        (r#"t = "\uDC73""#, "high surrogate"),
        (r#"t = "\u{D800}""#, "not a surrogate"),
        (r#"t = "\u{110000}""#, "10FFFF"),
        (r#"t = "\u{}""#, "10FFFF"),
        (r#"t = "\u12""#, "four hex digits"),
    ] {
        let e = error(src);
        assert!(e.contains(why), "{src}: {e}");
    }
}

#[test]
fn control_characters_must_be_escaped() {
    let e = error("t = \"a\u{7}b\"");
    assert!(e.contains("printable"), "{e}");
    let e = error("t = \"a\u{85}b\""); // C1
    assert!(e.contains("printable"), "{e}");
    let e = error("t = \"a\nb\""); // not in a text string
    assert!(e.contains("printable"), "{e}");
    // A byte string may hold line breaks (RFC 9165 grammars do).
    assert_eq!(bytes("t = '\n  a\r\n'"), b"\n  a\r\n");
}

#[test]
fn b64_literals_decode() {
    assert_eq!(bytes("t = b64'AQID'"), [1, 2, 3]);
    assert_eq!(bytes("t = b64'AQIDBA=='"), [1, 2, 3, 4]);
    assert_eq!(bytes("t = b64'AQIDBA'"), [1, 2, 3, 4]);
    assert_eq!(bytes("t = b64'-_8'"), [0xfb, 0xff]); // base64url
    assert_eq!(bytes("t = b64'+/8='"), [0xfb, 0xff]); // base64
    assert_eq!(bytes("t = b64' AQ ID '"), [1, 2, 3]);
    let e = error("t = b64'A'");
    assert!(e.contains("base64"), "{e}");
}

#[test]
fn hex_literals_need_whole_bytes() {
    assert_eq!(bytes("t = h'01 02 ff'"), [1, 2, 0xff]);
    let e = error("t = h'012'");
    assert!(e.contains("even number of hex digits"), "{e}");
    let e = error("t = h'0g'");
    assert!(e.contains("hex digits"), "{e}");
}

#[test]
fn unclosed_strings_say_so() {
    assert!(error(r#"t = "abc"#).contains("close the text string"));
    assert!(error("t = 'abc").contains("close the byte string"));
}

#[test]
fn simple_values_given_as_types() {
    for src in ["t = #7.<20..21>", "t = #7.< 25 >", "t = #7.<SIMPLE>"] {
        assert!(matches!(parse(src), Ok(Type2::SimpleBy(_))), "{src}");
    }
    // `#7.25` stays a major type with its additional information.
    assert!(matches!(
        parse("t = #7.25"),
        Ok(Type2::MajorType(7, Some(25)))
    ));
    assert!(error("t = #7.<20").contains("'>'"));
}
