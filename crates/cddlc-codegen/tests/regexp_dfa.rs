//! A `.regexp`'s table (dgtlrift/cddlc#351) matches the same texts as the
//! engine `cddlc validate` uses, matching the whole text.

use cddlc_codegen::RegexpDfa;

fn agree(pattern: &str, texts: &[&str]) {
    let dfa = RegexpDfa::new(pattern).expect("a table");
    let re = regex::Regex::new(&format!(r"\A(?:{pattern})\z")).unwrap();
    for t in texts {
        assert_eq!(
            dfa.matches(t.as_bytes()),
            re.is_match(t),
            "{pattern:?} on {t:?}"
        );
    }
}

#[test]
fn the_whole_text_matches() {
    agree(
        "[0-9]{4}-[0-9]{2}-[0-9]{2}",
        &["2024-01-31", "2024-01-3", "x2024-01-31", "2024-01-311", ""],
    );
}

#[test]
fn a_shorter_alternative_first_still_lets_the_longer_match() {
    agree("a|ab", &["a", "ab", "abb", "b", ""]);
    agree("(?:a|ab)(?:c|bcd)", &["abcd", "ac", "abc", "abcdx"]);
}

#[test]
fn text_beyond_ascii() {
    agree(r"\w+ é.", &["héllo éa", "héllo é😀", "héllo é", "x é"]);
}

#[test]
fn the_abnf_lowering_of_rfc9165_codes() {
    let p = r"(?:(?:[\x41-\x5A]|[\x61-\x7A])){1,3}\x2D(?:(?:[\x30-\x39]))+";
    agree(p, &["ab-12", "abcd-1", "a-", "-1", "", &"x".repeat(70)]);
    assert!(RegexpDfa::new(p).unwrap().states < 64);
}

#[test]
fn a_pattern_the_table_cant_hold_is_none() {
    assert_eq!(RegexpDfa::new(r"\bfoo\b"), None);
    assert_eq!(RegexpDfa::new("(unclosed"), None);
}
