//! String literals in each target language (dgtlrift/cddlc#137) and a path's
//! quoted key (dgtlrift/cddlc#164).

use cddlc_codegen::describe::json_quote;
use cddlc_codegen::{java_comment_safe, string_literal, StringSyntax};

const HARD: &str = "q\" b\\ n\n t\t bel\u{7} del\u{7f} c1\u{85} zw\u{200b} $ ??= \u{1F073}";

#[test]
fn each_language_escapes_control_characters_its_own_way() {
    let cases = [
        (
            StringSyntax::C,
            "\"q\\\" b\\\\ n\\n t\\t bel\\007 del\\177 c1\\302\\205 zw\u{200b} $ ?\\?= \u{1F073}\"",
        ),
        (
            StringSyntax::Go,
            "\"q\\\" b\\\\ n\\n t\\t bel\\007 del\\177 c1\\302\\205 zw\u{200b} $ ??= \u{1F073}\"",
        ),
        (
            StringSyntax::Java,
            "\"q\\\" b\\\\ n\\n t\\t bel\\007 del\\177 c1\\205 zw\u{200b} $ ??= \u{1F073}\"",
        ),
        (
            StringSyntax::Python,
            "\"q\\\" b\\\\ n\\n t\\t bel\\007 del\\177 c1\\205 zw\u{200b} $ ??= \u{1F073}\"",
        ),
        (
            StringSyntax::CSharp,
            "\"q\\\" b\\\\ n\\n t\\t bel\\u0007 del\\u007f c1\\u0085 zw\u{200b} $ ??= \u{1F073}\"",
        ),
        (
            StringSyntax::JavaScript,
            "\"q\\\" b\\\\ n\\n t\\t bel\\x07 del\\x7f c1\\x85 zw\u{200b} $ ??= \u{1F073}\"",
        ),
        (
            StringSyntax::Dart,
            "\"q\\\" b\\\\ n\\n t\\t bel\\x07 del\\x7f c1\\x85 zw\u{200b} \\$ ??= \u{1F073}\"",
        ),
        (
            StringSyntax::Rust,
            "\"q\\\" b\\\\ n\\n t\\t bel\\u{7} del\\u{7f} c1\\u{85} zw\u{200b} $ ??= \u{1F073}\"",
        ),
    ];
    for (syntax, want) in cases {
        assert_eq!(string_literal(HARD, syntax), want, "{syntax:?}");
    }
}

#[test]
fn java_comments_keep_their_backslash_u() {
    assert_eq!(java_comment_safe("a = \"D\\u{6f}\""), "a = \"D\\\\u{6f}\"");
    // An even run is no escape already.
    assert_eq!(java_comment_safe("x \\\\u y"), "x \\\\u y");
    assert_eq!(java_comment_safe("x \\\\\\u y"), "x \\\\\\\\u y");
}

#[test]
fn a_quoted_key_is_a_json_string() {
    assert_eq!(json_quote("a b"), "\"a b\"");
    assert_eq!(json_quote("q\"\\"), "\"q\\\"\\\\\"");
    assert_eq!(
        json_quote("n\nt\tb\u{8}f\u{c}x\u{1}"),
        "\"n\\nt\\tb\\bf\\fx\\u0001\""
    );
    // Everything else as itself: DEL, non-ASCII.
    assert_eq!(json_quote("\u{7f}日\u{1F073}"), "\"\u{7f}日\u{1F073}\"");
}
