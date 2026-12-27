//! Reading CSV (RFC 4180) into the generic data model of
//! draft-bormann-cbor-cddl-csv (-09, §2), so `cddlc validate --csv` can check
//! a CSV file against CDDL (dgtlrift/cddlc#114):
//!
//! ```cddl
//! csv = [?header, *record]
//! header = [+header-field]
//! record = [+field]
//! header-field = text
//! field = text
//! ```
//!
//! A file is an array of rows; a row, an array of its fields; a field, text,
//! its quotes and doubled quotes removed. As the draft reads RFC 4180's ABNF,
//! a line ends in LF or CRLF (`CRLF = [CR] LF`), and a field may hold any
//! character but `"` and `,` unquoted. A last line without a line ending is
//! a row too; an empty last line isn't one.
//!
//! Two options, as the draft leaves them to the application:
//! - [`CsvOptions::header`]: the first row is a header, left out of the
//!   value, as anweiss/cddl's `--csv-header` does (the draft's `header`
//!   media type parameter). Without it, a header is the value's first row,
//!   which the schema can describe with `?header`.
//! - [`CsvOptions::numbers`]: an unquoted field that's a JSON number (`42`,
//!   `-1.5`, `1e3`) becomes that number, the translation the draft says the
//!   use of anything but `text` must come with. Quoted fields stay text.
use crate::Value;

/// How to read a CSV file.
#[derive(Debug, Clone, Copy, Default)]
pub struct CsvOptions {
    /// The first row is a header: leave it out.
    pub header: bool,
    /// An unquoted field that's a JSON number becomes a number.
    pub numbers: bool,
}

/// A position-tagged error from [`parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvError {
    /// Line, from 1.
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for CsvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for CsvError {}

/// Reads a CSV file into an array of rows, each an array of fields.
pub fn parse(text: &str, opts: CsvOptions) -> Result<Value, CsvError> {
    let mut rows = Vec::new();
    let mut row: Vec<Value> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut line = 1;
    let mut chars = text.chars().peekable();
    // Whether the current row has begun (a field or a comma seen).
    let mut started = false;
    let finish = |field: &mut String, quoted: bool, row: &mut Vec<Value>| {
        let f = std::mem::take(field);
        row.push(field_value(f, quoted, opts.numbers));
    };
    while let Some(c) = chars.next() {
        match c {
            '"' if field.is_empty() && !quoted => {
                quoted = true;
                started = true;
                let open = line;
                loop {
                    match chars.next() {
                        None => {
                            return Err(CsvError {
                                line: open,
                                message: "a quoted field isn't closed".into(),
                            })
                        }
                        Some('"') if chars.peek() == Some(&'"') => {
                            chars.next();
                            field.push('"');
                        }
                        Some('"') => break,
                        Some(c) => {
                            if c == '\n' {
                                line += 1;
                            }
                            field.push(c);
                        }
                    }
                }
                match chars.peek() {
                    None | Some(',' | '\n' | '\r') => {}
                    Some(c) => {
                        return Err(CsvError {
                            line,
                            message: format!("`{c}` after a quoted field's closing quote"),
                        })
                    }
                }
            }
            '"' => {
                return Err(CsvError {
                    line,
                    message: "a `\"` in an unquoted field (quote the field, and double the `\"`)"
                        .into(),
                })
            }
            ',' => {
                finish(&mut field, quoted, &mut row);
                quoted = false;
                started = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                finish(&mut field, quoted, &mut row);
                rows.push(Value::Array(std::mem::take(&mut row)));
                quoted = false;
                started = false;
                line += 1;
            }
            c => {
                if quoted {
                    return Err(CsvError {
                        line,
                        message: format!("`{c}` after a quoted field's closing quote"),
                    });
                }
                field.push(c);
                started = true;
            }
        }
    }
    if started {
        finish(&mut field, quoted, &mut row);
        rows.push(Value::Array(row));
    }
    if opts.header && !rows.is_empty() {
        rows.remove(0);
    }
    Ok(Value::Array(rows))
}

fn field_value(f: String, quoted: bool, numbers: bool) -> Value {
    if numbers && !quoted && looks_numeric(&f) {
        if let Ok(serde_json::Value::Number(n)) = serde_json::from_str::<serde_json::Value>(&f) {
            return Value::from(serde_json::Value::Number(n));
        }
    }
    Value::Text(f)
}

/// Whether `f` is a JSON number, and nothing else (`serde_json` would also
/// take ` 1` or `"1"`).
fn looks_numeric(f: &str) -> bool {
    let b = f.as_bytes();
    !b.is_empty()
        && (b[0] == b'-' || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E'))
}
