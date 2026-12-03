//! ABNF (RFC 5234, with RFC 7405's `%s` and `%i`) for CDDL's `.abnf` and
//! `.abnfb` control operators (RFC 9165 §3, dgtlrift/cddlc#137).
//!
//! The controller is an element on its first line, then zero or more rules:
//!
//! ```text
//! full-date
//! date-fullyear = 4DIGIT
//! full-date     = date-fullyear "-" date-month "-" date-mday
//! ...
//! ```
//!
//! [`Grammar::parse`] reads it; [`Grammar::matches`] checks a text (`.abnf`,
//! code points) or bytes (`.abnfb`) against the element as a whole; and
//! [`Grammar::to_regexp`] gives an equivalent regular expression when there is
//! one generated code can use: no recursion, only ASCII.

use std::collections::HashMap;

/// A parsed `.abnf` controller: the start element and the rules it may use.
#[derive(Debug, Clone, PartialEq)]
pub struct Grammar {
    start: Expr,
    rules: Vec<(String, Expr)>,
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Alt(Vec<Expr>),
    Seq(Vec<Expr>),
    Rep {
        min: u32,
        max: Option<u32>,
        e: Box<Expr>,
    },
    /// A rule, by its index in [`Grammar::rules`].
    Rule(usize),
    /// A string of code points; `ci` for ABNF's case-insensitive `"..."`.
    Lit {
        cps: Vec<u32>,
        ci: bool,
    },
    Range(u32, u32),
}

impl Grammar {
    /// Parses a controller: an element, then rules, a line feed or CR LF
    /// between lines (RFC 9165 §3), comments and continuation lines as ABNF has
    /// them. Rule names are case-insensitive; `=/` adds alternatives.
    pub fn parse(src: &str) -> Result<Grammar, String> {
        let src = src.replace("\r\n", "\n");
        let text: Vec<&str> = src
            .split('\n')
            .map(strip_comment)
            .filter(|l| !l.trim().is_empty())
            .collect();
        // Logical lines: a rule line indented more than the rules' own
        // indentation continues the rule before it (ABNF's continuation lines),
        // whether or not the block as a whole was dedented.
        let indent = |l: &str| l.len() - l.trim_start_matches([' ', '\t']).len();
        let base = text.iter().skip(1).map(|l| indent(l)).min().unwrap_or(0);
        let mut lines: Vec<String> = Vec::new();
        for (i, line) in text.iter().enumerate() {
            if i > 1 && indent(line) > base {
                let last = lines.last_mut().expect("a rule before");
                last.push(' ');
                last.push_str(line.trim());
            } else {
                lines.push(line.trim().to_owned());
            }
        }
        let Some((first, rest)) = lines.split_first() else {
            return Err("the ABNF is empty: it needs an element on its first line".into());
        };
        // Rule names first, so references resolve in any order.
        let mut names: Vec<String> = Vec::new();
        let mut bodies: Vec<(usize, String)> = Vec::new();
        for line in rest {
            let (name, incremental, body) = split_rule(line)?;
            let key = name.to_ascii_lowercase();
            let idx = match names.iter().position(|n| *n == key) {
                Some(i) if incremental => i,
                Some(_) => return Err(format!("rule '{name}' is defined twice (use =/ to add)")),
                None if incremental => {
                    return Err(format!(
                        "'{name} =/' adds to a rule that isn't defined before"
                    ))
                }
                None => {
                    names.push(key);
                    names.len() - 1
                }
            };
            bodies.push((idx, body.to_owned()));
        }
        let mut rules: Vec<Option<Expr>> = vec![None; names.len()];
        for (idx, body) in bodies {
            let e = Parser::new(&body, &names).elements()?;
            rules[idx] = Some(match rules[idx].take() {
                None => e,
                Some(Expr::Alt(mut alts)) => {
                    alts.push(e);
                    Expr::Alt(alts)
                }
                Some(prev) => Expr::Alt(vec![prev, e]),
            });
        }
        let start = Parser::new(first, &names).elements()?;
        Ok(Grammar {
            start,
            rules: names
                .into_iter()
                .zip(rules)
                .map(|(n, e)| (n, e.expect("every name has a body")))
                .collect(),
        })
    }

    /// Whether `input` (code points for `.abnf`, bytes for `.abnfb`) is the
    /// start element, as a whole.
    pub fn matches(&self, input: &[u32]) -> bool {
        let mut m = Matcher {
            g: self,
            input,
            memo: HashMap::new(),
            steps: 0,
        };
        m.ends(&self.start, 0).contains(&input.len())
    }

    /// A short input the start element accepts: each repetition at its
    /// minimum, an alternation's first alternative that ends, a range's first
    /// value. `None` when the grammar accepts nothing cddlc can find.
    pub fn example(&self) -> Option<Vec<u32>> {
        let mut out = Vec::new();
        self.build(&self.start, &mut Vec::new(), &mut out)?;
        self.matches(&out).then_some(out)
    }

    fn build(&self, e: &Expr, stack: &mut Vec<usize>, out: &mut Vec<u32>) -> Option<()> {
        match e {
            Expr::Lit { cps, .. } => out.extend(cps),
            Expr::Range(lo, _) => out.push(*lo),
            Expr::Seq(items) => {
                for i in items {
                    self.build(i, stack, out)?;
                }
            }
            Expr::Alt(alts) => {
                let mark = out.len();
                let ok = alts.iter().any(|a| {
                    out.truncate(mark);
                    self.build(a, stack, out).is_some()
                });
                if !ok {
                    return None;
                }
            }
            Expr::Rep { min, e, .. } => {
                for _ in 0..*min {
                    self.build(e, stack, out)?;
                }
            }
            Expr::Rule(i) => {
                // A rule within itself: another alternative has to end it.
                if stack.iter().filter(|&&r| r == *i).count() >= 2 {
                    return None;
                }
                stack.push(*i);
                let r = self.build(&self.rules[*i].1, stack, out);
                stack.pop();
                r?;
            }
        }
        Some(())
    }

    /// An equivalent regular expression, matching the whole text, in the
    /// syntax every backend's engine shares; `None` for a recursive grammar,
    /// one with terminals beyond ASCII, or one too large.
    pub fn to_regexp(&self) -> Option<String> {
        let mut out = String::new();
        self.regexp(&self.start, &mut Vec::new(), &mut out)?;
        (out.len() <= 20_000).then_some(out)
    }

    fn regexp(&self, e: &Expr, stack: &mut Vec<usize>, out: &mut String) -> Option<()> {
        match e {
            Expr::Alt(alts) => {
                out.push_str("(?:");
                for (i, a) in alts.iter().enumerate() {
                    if i > 0 {
                        out.push('|');
                    }
                    self.regexp(a, stack, out)?;
                }
                out.push(')');
            }
            Expr::Seq(items) => {
                for i in items {
                    self.regexp(i, stack, out)?;
                }
            }
            Expr::Rep { min, max, e } => {
                out.push_str("(?:");
                self.regexp(e, stack, out)?;
                out.push(')');
                match (min, max) {
                    (0, None) => out.push('*'),
                    (1, None) => out.push('+'),
                    (0, Some(1)) => out.push('?'),
                    (n, None) => out.push_str(&format!("{{{n},}}")),
                    (n, Some(m)) if n == m => out.push_str(&format!("{{{n}}}")),
                    (n, Some(m)) => out.push_str(&format!("{{{n},{m}}}")),
                }
            }
            Expr::Rule(i) => {
                if stack.contains(i) {
                    return None; // recursive: no regular expression
                }
                stack.push(*i);
                out.push_str("(?:");
                self.regexp(&self.rules[*i].1, stack, out)?;
                out.push(')');
                stack.pop();
            }
            Expr::Lit { cps, ci } => {
                for &c in cps {
                    let ch = char::from_u32(c).filter(char::is_ascii)?;
                    if *ci && ch.is_ascii_alphabetic() {
                        out.push_str(&format!(
                            "[{}{}]",
                            ch.to_ascii_lowercase(),
                            ch.to_ascii_uppercase()
                        ));
                    } else {
                        out.push_str(&escape(ch));
                    }
                }
            }
            Expr::Range(lo, hi) => {
                let lo = char::from_u32(*lo).filter(char::is_ascii)?;
                let hi = char::from_u32(*hi).filter(char::is_ascii)?;
                out.push_str(&format!("[{}-{}]", escape(lo), escape(hi)));
            }
        }
        Some(())
    }
}

/// A character in a regular expression: letters and digits as themselves,
/// anything else as `\xHH`, which every engine reads the same way.
fn escape(c: char) -> String {
    if c.is_ascii_alphanumeric() {
        c.to_string()
    } else {
        format!("\\x{:02X}", c as u32)
    }
}

/// A line without its `;` comment (outside quotes and prose).
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut prose = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' if !prose => quoted = !quoted,
            '<' if !quoted => prose = true,
            '>' if !quoted => prose = false,
            ';' if !quoted && !prose => return &line[..i],
            _ => {}
        }
    }
    line
}

/// `name = body` or `name =/ body`.
fn split_rule(line: &str) -> Result<(&str, bool, &str), String> {
    let Some(eq) = line.find('=') else {
        return Err(format!("expected 'name = ...' in the ABNF: {line}"));
    };
    let name = line[..eq].trim();
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !valid {
        return Err(format!("'{name}' isn't an ABNF rule name"));
    }
    match line[eq + 1..].strip_prefix('/') {
        Some(body) => Ok((name, true, body)),
        None => Ok((name, false, &line[eq + 1..])),
    }
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
    names: &'a [String],
}

impl<'a> Parser<'a> {
    fn new(s: &'a str, names: &'a [String]) -> Self {
        Parser {
            s: s.as_bytes(),
            pos: 0,
            names,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    fn err(&self, what: &str) -> String {
        let at = String::from_utf8_lossy(&self.s[self.pos.min(self.s.len())..]);
        format!("expected {what} in the ABNF at '{at}'")
    }

    /// The whole input as an alternation.
    fn elements(mut self) -> Result<Expr, String> {
        let e = self.alternation()?;
        self.ws();
        if self.pos < self.s.len() {
            return Err(self.err("'/' or the end of the rule"));
        }
        Ok(e)
    }

    fn alternation(&mut self) -> Result<Expr, String> {
        let mut alts = vec![self.concatenation()?];
        loop {
            self.ws();
            if self.peek() != Some(b'/') {
                break;
            }
            self.pos += 1;
            alts.push(self.concatenation()?);
        }
        Ok(if alts.len() == 1 {
            alts.pop().expect("one")
        } else {
            Expr::Alt(alts)
        })
    }

    fn concatenation(&mut self) -> Result<Expr, String> {
        let mut items = Vec::new();
        loop {
            self.ws();
            match self.peek() {
                None | Some(b'/' | b')' | b']') => break,
                _ => items.push(self.repetition()?),
            }
        }
        match items.len() {
            0 => Err(self.err("an element")),
            1 => Ok(items.pop().expect("one")),
            _ => Ok(Expr::Seq(items)),
        }
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        std::str::from_utf8(&self.s[start..self.pos])
            .ok()
            .filter(|t| !t.is_empty())
            .and_then(|t| t.parse().ok())
    }

    fn repetition(&mut self) -> Result<Expr, String> {
        let min = self.number();
        let (min, max) = if self.peek() == Some(b'*') {
            self.pos += 1;
            (min.unwrap_or(0), self.number())
        } else {
            match min {
                Some(n) => (n, Some(n)),
                None => return self.element(),
            }
        };
        let e = self.element()?;
        Ok(Expr::Rep {
            min,
            max,
            e: Box::new(e),
        })
    }

    fn element(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some(b'(') | Some(b'[') => {
                let close = if self.peek() == Some(b'(') {
                    b')'
                } else {
                    b']'
                };
                self.pos += 1;
                let e = self.alternation()?;
                self.ws();
                if self.peek() != Some(close) {
                    return Err(self.err(if close == b')' { "')'" } else { "']'" }));
                }
                self.pos += 1;
                Ok(if close == b']' {
                    Expr::Rep {
                        min: 0,
                        max: Some(1),
                        e: Box::new(e),
                    }
                } else {
                    e
                })
            }
            Some(b'"') => self.quoted(true),
            Some(b'%') => {
                self.pos += 1;
                match self.peek().map(|c| c.to_ascii_lowercase()) {
                    Some(b's') => {
                        self.pos += 1;
                        self.quoted(false)
                    }
                    Some(b'i') => {
                        self.pos += 1;
                        self.quoted(true)
                    }
                    Some(b'x') => self.num_val(16),
                    Some(b'd') => self.num_val(10),
                    Some(b'b') => self.num_val(2),
                    _ => Err(self.err("%x, %d, %b, %s or %i")),
                }
            }
            Some(b'<') => Err("prose values (<...>) can't be checked".into()),
            Some(c) if c.is_ascii_alphabetic() => {
                let start = self.pos;
                while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == b'-') {
                    self.pos += 1;
                }
                let name = String::from_utf8_lossy(&self.s[start..self.pos]).to_ascii_lowercase();
                match self.names.iter().position(|n| *n == name) {
                    Some(i) => Ok(Expr::Rule(i)),
                    None => Err(format!(
                        "the ABNF refers to rule '{name}', which it doesn't define \
                         (RFC 9165: core rules such as DIGIT aren't built in)"
                    )),
                }
            }
            _ => Err(self.err("an element")),
        }
    }

    fn quoted(&mut self, ci: bool) -> Result<Expr, String> {
        if self.peek() != Some(b'"') {
            return Err(self.err("'\"'"));
        }
        self.pos += 1;
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c != b'"') {
            self.pos += 1;
        }
        if self.peek() != Some(b'"') {
            return Err(self.err("a closing '\"'"));
        }
        let text = String::from_utf8_lossy(&self.s[start..self.pos]).into_owned();
        self.pos += 1;
        Ok(Expr::Lit {
            cps: text.chars().map(|c| c as u32).collect(),
            ci,
        })
    }

    /// `%x41`, `%x41-5A`, `%x41.42.43` (the `x` not yet read).
    fn num_val(&mut self, radix: u32) -> Result<Expr, String> {
        self.pos += 1;
        let digit = |c: u8| (c as char).is_digit(radix);
        let read = |p: &mut Self| -> Result<u32, String> {
            let start = p.pos;
            while matches!(p.peek(), Some(c) if digit(c)) {
                p.pos += 1;
            }
            let t = std::str::from_utf8(&p.s[start..p.pos]).unwrap_or("");
            u32::from_str_radix(t, radix).map_err(|_| p.err("a number"))
        };
        let first = read(self)?;
        match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                let hi = read(self)?;
                if hi < first {
                    return Err(self.err("a range whose end isn't below its start"));
                }
                Ok(Expr::Range(first, hi))
            }
            Some(b'.') => {
                let mut cps = vec![first];
                while self.peek() == Some(b'.') {
                    self.pos += 1;
                    cps.push(read(self)?);
                }
                Ok(Expr::Lit { cps, ci: false })
            }
            _ => Ok(Expr::Lit {
                cps: vec![first],
                ci: false,
            }),
        }
    }
}

/// Every end position each way of matching an expression at a position, so
/// ambiguous grammars (`*DIGIT DIGIT`) match as ABNF means them.
struct Matcher<'g, 'i> {
    g: &'g Grammar,
    input: &'i [u32],
    /// Rules' results by (rule, start); `None` while one is being worked out,
    /// so left recursion ends instead of looping.
    memo: HashMap<(usize, usize), Option<Vec<usize>>>,
    steps: usize,
}

/// The most work one match may take, a guard against pathological grammars.
const MAX_STEPS: usize = 2_000_000;

impl Matcher<'_, '_> {
    fn ends(&mut self, e: &Expr, at: usize) -> Vec<usize> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return vec![];
        }
        let mut out = match e {
            Expr::Lit { cps, ci } => {
                let fits = self.input.get(at..at + cps.len()).is_some_and(|got| {
                    got.iter().zip(cps).all(|(&g, &w)| {
                        g == w
                            || (*ci
                                && w < 128
                                && g < 128
                                && (g as u8).eq_ignore_ascii_case(&(w as u8)))
                    })
                });
                if fits {
                    vec![at + cps.len()]
                } else {
                    vec![]
                }
            }
            Expr::Range(lo, hi) => match self.input.get(at) {
                Some(c) if (lo..=hi).contains(&c) => vec![at + 1],
                _ => vec![],
            },
            Expr::Alt(alts) => alts.iter().flat_map(|a| self.ends(a, at)).collect(),
            Expr::Seq(items) => {
                let mut here = vec![at];
                for item in items {
                    let mut next = Vec::new();
                    for p in here {
                        next.extend(self.ends(item, p));
                    }
                    next.sort_unstable();
                    next.dedup();
                    if next.is_empty() {
                        return next;
                    }
                    here = next;
                }
                here
            }
            Expr::Rep { min, max, e } => {
                let mut all = Vec::new();
                let mut here = vec![at];
                let mut n = 0u32;
                loop {
                    if n >= *min {
                        all.extend(here.iter().copied());
                    }
                    if max.is_some_and(|m| n >= m) || here.is_empty() {
                        break;
                    }
                    let mut next = Vec::new();
                    for &p in &here {
                        // An iteration must move on, or `*("")` would never end.
                        next.extend(self.ends(e, p).into_iter().filter(|&q| q > p));
                    }
                    next.sort_unstable();
                    next.dedup();
                    // Positions already reached past the minimum add nothing.
                    if n >= *min {
                        next.retain(|q| !all.contains(q));
                    }
                    here = next;
                    n += 1;
                }
                all
            }
            Expr::Rule(i) => {
                if let Some(done) = self.memo.get(&(*i, at)) {
                    return done.clone().unwrap_or_default();
                }
                self.memo.insert((*i, at), None);
                let rule = &self.g.rules[*i].1;
                let r = self.ends(rule, at);
                self.memo.insert((*i, at), Some(r.clone()));
                r
            }
        };
        out.sort_unstable();
        out.dedup();
        out
    }
}
