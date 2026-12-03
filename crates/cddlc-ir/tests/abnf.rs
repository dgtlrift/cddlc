//! The ABNF engine behind `.abnf` / `.abnfb` (RFC 9165 §3, dgtlrift/cddlc#137).

use cddlc_ir::abnf::Grammar;

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn g(src: &str) -> Grammar {
    Grammar::parse(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

const DATE: &str = "full-date
date-fullyear   = 4DIGIT
date-month      = 2DIGIT  ; 01-12
date-mday       = 2DIGIT
full-date       = date-fullyear \"-\" date-month \"-\" date-mday
DIGIT           = %x30-39 ; 0-9
";

#[test]
fn a_date() {
    let d = g(DATE);
    assert!(d.matches(&cps("2024-02-29")));
    for bad in ["2024-2-29", "2024-02-29Z", "", "abcd-ef-gh"] {
        assert!(!d.matches(&cps(bad)), "{bad}");
    }
}

#[test]
fn ambiguous_repetitions_still_match() {
    // `*DIGIT` must leave the last digit to `DIGIT`.
    let d = g("n\nn = *DIGIT DIGIT\nDIGIT = %x30-39");
    assert!(d.matches(&cps("123")));
    assert!(!d.matches(&cps("")));
    let a = g("x\nx = *(\"a\" / \"ab\") \"b\"");
    assert!(a.matches(&cps("abab")));
    assert!(a.matches(&cps("ab")));
}

#[test]
fn quoted_strings_ignore_case_unless_s() {
    assert!(g("\"GET\"").matches(&cps("get")));
    assert!(g("%i\"GET\"").matches(&cps("gEt")));
    assert!(!g("%s\"GET\"").matches(&cps("get")));
    assert!(g("%s\"GET\"").matches(&cps("GET")));
}

#[test]
fn numeric_values() {
    assert!(g("%x41.42.43").matches(&cps("ABC")));
    assert!(g("%d65-90").matches(&cps("Q")));
    assert!(g("%b1000001").matches(&cps("A")));
    assert!(g("%x1F073").matches(&cps("\u{1F073}")));
}

#[test]
fn options_repetition_bounds_and_incremental_rules() {
    let r = g("r\nr = 2*3\"a\" [\"b\"]\nr =/ \"c\"");
    for ok in ["aa", "aaa", "aab", "c"] {
        assert!(r.matches(&cps(ok)), "{ok}");
    }
    for bad in ["a", "aaaa", "b", "ab"] {
        assert!(!r.matches(&cps(bad)), "{bad}");
    }
}

#[test]
fn recursion() {
    let p = g("p\np = \"(\" *p \")\"");
    assert!(p.matches(&cps("(()(()))")));
    assert!(!p.matches(&cps("(()")));
    assert_eq!(
        p.to_regexp(),
        None,
        "a recursive grammar has no regular expression"
    );
}

#[test]
fn bytes_for_abnfb() {
    // RFC 9165 Figure 3's OID grammar, over bytes.
    let oid = g("oid\noid = 1*arc\narc = [nlsb] %x00-7f\nnlsb = %x81-ff *%x80-ff");
    assert!(oid.matches(&[0x2b, 0x06, 0x01, 0x81, 0x02]));
    assert!(!oid.matches(&[0x2b, 0x81]));
    assert_eq!(oid.to_regexp(), None, "bytes beyond ASCII");
    assert_eq!(oid.example(), Some(vec![0]));
}

#[test]
fn continuation_lines_and_indentation() {
    // Indented as a whole (not dedented), with a continuation line.
    let src = "t\n  t = \"a\"\n      \"b\"\n  u = \"c\"";
    let t = g(src);
    assert!(t.matches(&cps("ab")));
}

#[test]
fn errors() {
    for (src, why) in [
        ("", "empty"),
        ("x\nx = DIGIT", "doesn't define"),
        ("x\nx = \"a\"\nx = \"b\"", "twice"),
        ("x\nx =/ \"a\"", "isn't defined before"),
        ("x\nx = <prose>", "prose"),
        ("x\nx = (\"a\"", "')'"),
        ("x\n1x = \"a\"", "rule name"),
    ] {
        let e = Grammar::parse(src).expect_err(src);
        assert!(e.contains(why), "{src}: {e}");
    }
}

#[test]
fn the_regular_expression_accepts_what_the_grammar_does() {
    let d = g(DATE);
    let re = regex::Regex::new(&format!("^(?:{})$", d.to_regexp().expect("a date has one")))
        .expect("valid");
    for s in ["2024-02-29", "0000-00-00", "2024-2-29", "2024-02-29Z", "x"] {
        assert_eq!(re.is_match(s), d.matches(&cps(s)), "{s}");
    }
    // Case-insensitive literals become classes; punctuation is \xHH.
    let h = g("h\nh = \"Ab\" \".\" 1*2%x30-39");
    assert_eq!(
        h.to_regexp().as_deref(),
        Some("(?:[aA][bB]\\x2E(?:[0-9]){1,2})")
    );
}

#[test]
fn examples_are_accepted() {
    for src in [
        DATE,
        "p\np = \"(\" *p \")\"",
        "x\nx = \"q\" / 2DIGIT\nDIGIT = %x30-39",
    ] {
        let gr = g(src);
        let e = gr.example().unwrap_or_else(|| panic!("{src}"));
        assert!(gr.matches(&e), "{src}");
    }
}
