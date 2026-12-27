//! Reading CBOR diagnostic notation, EDN (RFC 8949 §8, Appendix G, and
//! draft-ietf-cbor-edn-literals), into a [`Value`], so `cddlc validate --edn`
//! can check a hand-written instance: `{1: h'01', 2: "x"}` is much easier to
//! write than binary CBOR (dgtlrift/cddlc#114).
//!
//! What it reads:
//! - integers in decimal, `0x`, `0o` and `0b`, signed, with an optional
//!   encoding indicator (`_0` to `_3`, `_i`), which doesn't change the value;
//! - floats: decimal (`1.5`, `1e3`), hexadecimal (`0x1.8p1`), `Infinity`,
//!   `-Infinity` and `NaN`. With `_1`, `_2` or `_3` the float has that width
//!   (16, 32 or 64 bits), which `float16` / `float32` / `float64` check;
//!   without one, any float type matches;
//! - text strings `"..."` with JSON's escapes, and byte strings: `h'...'`,
//!   `b64'...'` (base64 or base64url), `b32'...'`, `h32'...'`, and `'...'`
//!   (the text's UTF-8 bytes). Strings side by side are one string
//!   (`"a" "b"`); one with a byte string among them is bytes;
//! - `(_ ...)`, a string streamed in chunks, as the chunks joined;
//! - arrays `[...]` and maps `{k: v, ...}`, `[_ ...]` and `{_ ...}`
//!   (indefinite length) too, with an optional trailing comma;
//! - tags `N(...)`, `simple(N)`, `true`, `false`, `null`, `undefined`;
//! - embedded CBOR `<<a, b>>`: the encoding of the sequence, as a byte
//!   string;
//! - comments: `/ ... /` and `#` to the end of the line.
//!
//! Application extensions other than `h`, `b64`, `b32` and `h32` (`dt'...'`,
//! `ip'...'`) are refused by name.
use crate::Value;

/// A position-tagged error from [`parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdnError {
    /// Line, from 1.
    pub line: usize,
    /// Column in characters, from 1.
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for EdnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for EdnError {}

/// Parses one data item in diagnostic notation.
pub fn parse(text: &str) -> Result<Value, EdnError> {
    let mut p = Parser {
        s: text.as_bytes(),
        text,
        i: 0,
    };
    p.skip()?;
    let v = p.value()?;
    p.skip()?;
    if p.i < p.s.len() {
        return Err(p.err("expected the end of the input after one data item"));
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
}

/// A string as read: text, or bytes (so juxtaposed strings can join).
enum Str {
    Text(String),
    Bytes(Vec<u8>),
}

impl Parser<'_> {
    fn err(&self, message: impl Into<String>) -> EdnError {
        self.err_at(self.i, message)
    }

    fn err_at(&self, at: usize, message: impl Into<String>) -> EdnError {
        let before = &self.text[..at.min(self.text.len())];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        EdnError {
            line,
            column,
            message: message.into(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), EdnError> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(self.err(format!("expected '{}'", c as char)))
        }
    }

    /// Skips whitespace and comments.
    fn skip(&mut self) -> Result<(), EdnError> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => self.i += 1,
                Some(b'#') => {
                    while !matches!(self.peek(), None | Some(b'\n')) {
                        self.i += 1;
                    }
                }
                Some(b'/') => {
                    let start = self.i;
                    self.i += 1;
                    while !matches!(self.peek(), None | Some(b'/')) {
                        self.i += 1;
                    }
                    if !self.eat(b'/') {
                        return Err(self.err_at(start, "comment not closed with '/'"));
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self) -> Result<Value, EdnError> {
        match self.peek() {
            None => Err(self.err("expected a data item")),
            Some(b'[') => self.array(),
            Some(b'{') => self.map(),
            Some(b'<') => self.embedded(),
            Some(b'(') => self.streamed(),
            Some(b'"' | b'\'') => self.strings(),
            Some(b'-' | b'0'..=b'9') => self.tagged_or_number(),
            Some(c) if c.is_ascii_alphabetic() => self.word(),
            Some(_) => Err(self.err("expected a data item")),
        }
    }

    /// A word: a keyword, `Infinity`, `NaN`, `simple(N)`, or a prefixed
    /// string (`h'...'`).
    fn word(&mut self) -> Result<Value, EdnError> {
        let start = self.i;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            self.i += 1;
        }
        let w = &self.text[start..self.i];
        if self.peek() == Some(b'\'') {
            self.i = start;
            return self.strings();
        }
        // `Infinity_1`: the word, then its encoding indicator.
        let w = w.split('_').next().unwrap_or(w);
        match w {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            "null" => Ok(Value::Null),
            "undefined" => Ok(Value::Undefined),
            "Infinity" | "NaN" => {
                self.i = start;
                self.number()
            }
            "simple" => {
                self.skip()?;
                self.expect(b'(')?;
                self.skip()?;
                let at = self.i;
                let n = match self.value()? {
                    Value::Uint(n) if n <= 255 && !(24..32).contains(&n) => n as u8,
                    _ => return Err(self.err_at(at, "simple(N) takes 0 to 23 or 32 to 255")),
                };
                self.skip()?;
                self.expect(b')')?;
                Ok(match n {
                    20 => Value::Bool(false),
                    21 => Value::Bool(true),
                    22 => Value::Null,
                    23 => Value::Undefined,
                    n => Value::Simple(n),
                })
            }
            _ => Err(self.err_at(start, format!("unknown word `{w}`"))),
        }
    }

    fn array(&mut self) -> Result<Value, EdnError> {
        self.expect(b'[')?;
        self.skip()?;
        self.indefinite()?;
        let mut items = Vec::new();
        loop {
            self.skip()?;
            if self.eat(b']') {
                return Ok(Value::Array(items));
            }
            items.push(self.value()?);
            self.skip()?;
            if !self.eat(b',') {
                self.skip()?;
                self.expect(b']')?;
                return Ok(Value::Array(items));
            }
        }
    }

    fn map(&mut self) -> Result<Value, EdnError> {
        self.expect(b'{')?;
        self.skip()?;
        self.indefinite()?;
        let mut entries = Vec::new();
        loop {
            self.skip()?;
            if self.eat(b'}') {
                return Ok(Value::Map(entries));
            }
            let k = self.value()?;
            self.skip()?;
            self.expect(b':')?;
            self.skip()?;
            let v = self.value()?;
            entries.push((k, v));
            self.skip()?;
            if !self.eat(b',') {
                self.skip()?;
                self.expect(b'}')?;
                return Ok(Value::Map(entries));
            }
        }
    }

    /// The `_` that marks an indefinite-length array, map or string.
    fn indefinite(&mut self) -> Result<bool, EdnError> {
        if self.peek() == Some(b'_')
            && !self
                .s
                .get(self.i + 1)
                .is_some_and(|c| c.is_ascii_alphanumeric())
        {
            self.i += 1;
            self.skip()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `<<a, b>>`: the CBOR encoding of the sequence, as a byte string.
    fn embedded(&mut self) -> Result<Value, EdnError> {
        let start = self.i;
        if !self.text[self.i..].starts_with("<<") {
            return Err(self.err("expected '<<'"));
        }
        self.i += 2;
        let mut bytes = Vec::new();
        loop {
            self.skip()?;
            if self.text[self.i..].starts_with(">>") {
                self.i += 2;
                return Ok(Value::Bytes(bytes));
            }
            if self.i >= self.s.len() {
                return Err(self.err_at(start, "embedded CBOR not closed with '>>'"));
            }
            bytes.extend(crate::cbor::encode(&self.value()?));
            self.skip()?;
            if !self.eat(b',') {
                self.skip()?;
                if !self.text[self.i..].starts_with(">>") {
                    return Err(self.err("expected '>>'"));
                }
                self.i += 2;
                return Ok(Value::Bytes(bytes));
            }
        }
    }

    /// `(_ "a", "b")`: a string streamed in chunks, as the chunks joined.
    fn streamed(&mut self) -> Result<Value, EdnError> {
        let start = self.i;
        self.expect(b'(')?;
        self.skip()?;
        if !self.indefinite()? {
            return Err(self.err_at(start, "expected '(_' for a string streamed in chunks"));
        }
        let mut chunks = Vec::new();
        loop {
            self.skip()?;
            if self.eat(b')') {
                break;
            }
            let at = self.i;
            match self.value()? {
                Value::Text(t) => chunks.push(Str::Text(t)),
                Value::Bytes(b) => chunks.push(Str::Bytes(b)),
                _ => return Err(self.err_at(at, "a streamed string's chunks are strings")),
            }
            self.skip()?;
            if !self.eat(b',') {
                self.skip()?;
                self.expect(b')')?;
                break;
            }
        }
        Ok(join(chunks))
    }

    /// One string, or several side by side, joined.
    fn strings(&mut self) -> Result<Value, EdnError> {
        let mut parts = vec![self.string()?];
        loop {
            let save = self.i;
            self.skip()?;
            if matches!(self.peek(), Some(b'"' | b'\'')) || self.at_prefixed() {
                parts.push(self.string()?);
            } else {
                self.i = save;
                return Ok(join(parts));
            }
        }
    }

    /// Whether a prefixed string (`h'`, `b64'`) starts here.
    fn at_prefixed(&self) -> bool {
        let rest = &self.s[self.i..];
        let n = rest
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        n > 0 && rest.get(n) == Some(&b'\'')
    }

    fn string(&mut self) -> Result<Str, EdnError> {
        let start = self.i;
        if self.peek() == Some(b'"') {
            return self.text_string().map(Str::Text);
        }
        let n = self.s[self.i..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        let prefix = self.text[self.i..self.i + n].to_owned();
        self.i += n;
        let body = self.quoted(b'\'')?;
        let bytes = match prefix.as_str() {
            "" => Ok(body.into_bytes()),
            "h" => hex(&strip_comments(&body)),
            "b64" => base64(&strip_comments(&body)),
            "b32" => base32(&strip_comments(&body), BASE32),
            "h32" => base32(&strip_comments(&body), BASE32HEX),
            p => Err(format!(
                "the application extension `{p}'...'` isn't supported (h, b64, b32 and h32 are)"
            )),
        };
        bytes.map(Str::Bytes).map_err(|m| self.err_at(start, m))
    }

    /// A `"..."` string, with JSON's escapes.
    fn text_string(&mut self) -> Result<String, EdnError> {
        let start = self.i;
        let raw = self.quoted(b'"')?;
        serde_json::from_str::<String>(&format!("\"{raw}\""))
            .map_err(|e| self.err_at(start, format!("bad text string: {e}")))
    }

    /// The body of a string quoted with `q`, its escapes left in (a
    /// backslash keeps the next character from closing it).
    fn quoted(&mut self, q: u8) -> Result<String, EdnError> {
        let start = self.i;
        self.expect(q)?;
        let body = self.i;
        loop {
            match self.peek() {
                None => return Err(self.err_at(start, "string not closed")),
                Some(b'\\') => self.i += 2,
                Some(c) if c == q => break,
                Some(_) => self.i += 1,
            }
        }
        let raw = self.text[body..self.i.min(self.s.len())].to_owned();
        self.i += 1;
        if q == b'\'' {
            // In '...', \' and \\ are the escapes.
            return Ok(raw.replace("\\'", "'").replace("\\\\", "\\"));
        }
        Ok(raw)
    }

    /// A number, or a tag: `N(...)`.
    fn tagged_or_number(&mut self) -> Result<Value, EdnError> {
        let start = self.i;
        let n = self.number()?;
        if self.peek() != Some(b'(') {
            return Ok(n);
        }
        let Value::Uint(tag) = n else {
            return Err(self.err_at(start, "a tag number is an unsigned integer"));
        };
        self.i += 1;
        self.skip()?;
        let inner = self.value()?;
        self.skip()?;
        self.expect(b')')?;
        Ok(Value::Tag(tag, Box::new(inner)))
    }

    fn number(&mut self) -> Result<Value, EdnError> {
        let start = self.i;
        let neg = self.eat(b'-');
        let body = self.i;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'+' || c == b'-')
        {
            // A sign only after an exponent's `e` or `p`.
            if matches!(self.peek(), Some(b'+' | b'-'))
                && !matches!(self.s[self.i - 1], b'e' | b'E' | b'p' | b'P')
            {
                break;
            }
            // `_` starts the encoding indicator.
            self.i += 1;
        }
        let lit = self.text[body..self.i].to_owned();
        let width = self.encoding_indicator()?;
        let bad = |p: &Self| p.err_at(start, format!("bad number `{}`", &p.text[start..p.i]));
        let float = |x: f64| match width {
            Some(1) => Ok(Value::SizedFloat(x, 16)),
            Some(2) => Ok(Value::SizedFloat(x, 32)),
            Some(3) => Ok(Value::SizedFloat(x, 64)),
            Some(_) => Err(()),
            None => Ok(Value::Float(x)),
        };
        let sign = if neg { -1.0 } else { 1.0 };
        let lower = lit.to_ascii_lowercase();
        if lit == "Infinity" || lit == "NaN" {
            let x = if lit == "NaN" {
                f64::NAN
            } else {
                sign * f64::INFINITY
            };
            return float(x).map_err(|_| bad(self));
        }
        let (radix, digits) = match lower.get(..2) {
            Some("0x") => (16, &lit[2..]),
            Some("0o") => (8, &lit[2..]),
            Some("0b") => (2, &lit[2..]),
            _ => (10, &lit[..]),
        };
        let is_float = if radix == 16 {
            digits.contains(['.', 'p', 'P'])
        } else {
            radix == 10 && digits.contains(['.', 'e', 'E'])
        };
        if is_float {
            let x = if radix == 16 {
                hex_float(digits).ok_or_else(|| bad(self))?
            } else {
                digits.parse::<f64>().map_err(|_| bad(self))?
            };
            return float(sign * x).map_err(|_| bad(self));
        }
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return Err(bad(self));
        }
        let n = u128::from_str_radix(digits, radix).map_err(|_| bad(self))?;
        Ok(integer(n, neg))
    }

    /// `_0` to `_3` (16, 32, 64 bits for a float) or `_i`, after a number.
    fn encoding_indicator(&mut self) -> Result<Option<u8>, EdnError> {
        if self.peek() != Some(b'_') {
            return Ok(None);
        }
        let at = self.i;
        self.i += 1;
        match self.peek() {
            Some(c @ b'0'..=b'7') => {
                self.i += 1;
                Ok(Some(c - b'0'))
            }
            Some(b'i') => {
                self.i += 1;
                Ok(Some(255))
            }
            _ => Err(self.err_at(at, "bad encoding indicator")),
        }
    }
}

/// A CBOR integer: `-1 - n` for a negative one. Past 64 bits, the nearest
/// float, as the CBOR decoder does with a bignum-sized value.
fn integer(n: u128, neg: bool) -> Value {
    if !neg {
        return match u64::try_from(n) {
            Ok(u) => Value::Uint(u),
            Err(_) => Value::Float(n as f64),
        };
    }
    match i64::try_from(n) {
        Ok(0) => Value::Uint(0),
        Ok(i) => Value::Int(-i),
        Err(_) => Value::Float(-(n as f64)),
    }
}

fn join(parts: Vec<Str>) -> Value {
    if parts.iter().all(|p| matches!(p, Str::Text(_))) {
        return Value::Text(
            parts
                .into_iter()
                .map(|p| match p {
                    Str::Text(t) => t,
                    Str::Bytes(_) => unreachable!(),
                })
                .collect(),
        );
    }
    Value::Bytes(
        parts
            .into_iter()
            .flat_map(|p| match p {
                Str::Text(t) => t.into_bytes(),
                Str::Bytes(b) => b,
            })
            .collect(),
    )
}

/// A byte string's body without its whitespace and `/ ... /` and `# ...`
/// comments, which RFC 8949 §G.4 and edn-literals allow inside `h'...'`.
fn strip_comments(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '/' => {
                for c in chars.by_ref() {
                    if c == '/' {
                        break;
                    }
                }
            }
            '#' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

fn hex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("h'...' needs an even number of hex digits".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| format!("bad hex digits `{}`", &s[i..i + 2]))
        })
        .collect()
}

fn base64(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    let t = s.trim_end_matches('=').replace('-', "+").replace('_', "/");
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(t)
        .map_err(|e| format!("bad base64: {e}"))
}

const BASE32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const BASE32HEX: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";

/// RFC 4648 base32 (`b32'...'`) or base32hex (`h32'...'`), padding optional.
fn base32(s: &str, alphabet: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut acc: u64 = 0;
    let mut bits = 0;
    for c in s.trim_end_matches('=').bytes() {
        let v = alphabet
            .iter()
            .position(|&a| a == c.to_ascii_uppercase())
            .ok_or_else(|| format!("bad base32 digit `{}`", c as char))? as u64;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// A hexadecimal float's digits after `0x`: `1.8p1` is 3.0.
fn hex_float(s: &str) -> Option<f64> {
    let lower = s.to_ascii_lowercase();
    let (mant, exp) = match lower.split_once('p') {
        Some((m, e)) => (m.to_owned(), e.parse::<i32>().ok()?),
        None => (lower.clone(), 0),
    };
    let (int, frac) = mant.split_once('.').unwrap_or((&mant, ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let mut x = 0.0f64;
    for c in int.chars() {
        x = x * 16.0 + c.to_digit(16)? as f64;
    }
    let mut scale = 1.0 / 16.0;
    for c in frac.chars() {
        x += c.to_digit(16)? as f64 * scale;
        scale /= 16.0;
    }
    Some(x * 2f64.powi(exp))
}
