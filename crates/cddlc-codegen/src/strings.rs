//! String literals in each target language's syntax, for text a schema gives
//! (`"D\u{6f}mino's"`, `"tab\tbell\u{7}"`): RFC 9682's escapes let it hold any
//! character, and Rust's `{:?}` escapes (`\u{7}`, `\u{200b}`) aren't valid C,
//! C++, C#, Java, Go or Python.

/// Whose string literal syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringSyntax {
    /// C and C++: UTF-8 bytes; a control character as octal bytes.
    C,
    /// Go: UTF-8 bytes, as C.
    Go,
    /// Java: octal escapes of characters (no `\u`, which Java reads before it
    /// lexes).
    Java,
    /// C#: `\uXXXX`.
    CSharp,
    /// Python: octal escapes of characters.
    Python,
    /// JavaScript / TypeScript: `\xHH`.
    JavaScript,
    /// Dart: `\xHH`, and `$` escaped.
    Dart,
    /// Rust: `\u{...}`.
    Rust,
}

/// `s` as a double-quoted string literal: `"`, `\` and control characters
/// (C0, DEL, C1) escaped as `syntax` writes them, every other character as
/// itself, in UTF-8.
pub fn string_literal(s: &str, syntax: StringSyntax) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut prev = '\0';
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // `??=` is a trigraph in C (and C++ before 17).
            '?' if syntax == StringSyntax::C && prev == '?' => out.push_str("\\?"),
            '$' if syntax == StringSyntax::Dart => out.push_str("\\$"),
            c if is_control(c) => match syntax {
                StringSyntax::C | StringSyntax::Go => {
                    let mut buf = [0u8; 4];
                    for b in c.encode_utf8(&mut buf).bytes() {
                        out.push_str(&format!("\\{b:03o}"));
                    }
                }
                StringSyntax::Java | StringSyntax::Python => {
                    out.push_str(&format!("\\{:03o}", c as u32))
                }
                StringSyntax::CSharp => out.push_str(&format!("\\u{:04x}", c as u32)),
                StringSyntax::JavaScript | StringSyntax::Dart => {
                    out.push_str(&format!("\\x{:02x}", c as u32))
                }
                StringSyntax::Rust => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            },
            c => out.push(c),
        }
        prev = c;
    }
    out.push('"');
    out
}

/// A control character: C0, DEL or C1.
pub fn is_control(c: char) -> bool {
    (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32))
}

/// Text for a comment in a language that reads `\u` everywhere (Java, JLS
/// §3.3): a backslash starts a Unicode escape when an odd run of them comes
/// before a `u`, so each such run gets one more, and `\u{6f}` in a quoted
/// CDDL line stays text.
pub fn java_comment_safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = 0usize;
    for c in s.chars() {
        if c == 'u' && run % 2 == 1 {
            out.push('\\');
        }
        run = if c == '\\' { run + 1 } else { 0 };
        out.push(c);
    }
    out
}
