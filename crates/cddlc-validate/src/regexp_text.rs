//! Text that a `.regexp` accepts, for [`crate::sample`] (dgtlrift/cddlc#257).
//!
//! CDDL's `.regexp` matches the whole text (RFC 8610 §3.8.3), so text drawn
//! at random almost never fits. This builds text from the pattern itself: a
//! repetition's count, an alternation's branch and a class's character are
//! each chosen by `pick`. A `pick` that always gives 0 builds the shortest
//! text: each repetition at its minimum, the first branch, the first
//! character. A class's character is ASCII when the class has any.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use regex_syntax::hir::{Class, Hir, HirKind};

/// How many items past a repetition's minimum it may take, when it has no
/// maximum or a larger one.
const EXTRA_REPEATS: u32 = 4;

/// The longest text built: past it, repetitions stop at their minimum.
const MAX_LEN: usize = 256;

/// The parsed pattern, and the anchored regex that checks a text against it.
pub(crate) struct Pattern {
    hir: Hir,
    whole: regex::Regex,
}

thread_local! {
    static WHOLE: RefCell<HashMap<String, Result<regex::Regex, String>>> =
        RefCell::new(HashMap::new());
    static PATTERNS: RefCell<HashMap<String, Option<Rc<Pattern>>>> =
        RefCell::new(HashMap::new());
}

/// The regex that matches all of a text against `pattern`, compiled once per
/// pattern (a sample or a validation of many values checks it many times),
/// or why it doesn't compile.
pub(crate) fn whole(pattern: &str) -> Result<regex::Regex, String> {
    WHOLE.with(|c| {
        c.borrow_mut()
            .entry(pattern.to_owned())
            .or_insert_with(|| {
                regex::Regex::new(&format!(r"\A(?:{pattern})\z")).map_err(|e| e.to_string())
            })
            .clone()
    })
}

impl Pattern {
    /// The pattern, parsed once; `None` when it doesn't parse (the validator
    /// reports that).
    pub(crate) fn get(pattern: &str) -> Option<Rc<Self>> {
        PATTERNS.with(|c| {
            c.borrow_mut()
                .entry(pattern.to_owned())
                .or_insert_with(|| {
                    Some(Rc::new(Pattern {
                        hir: regex_syntax::Parser::new().parse(pattern).ok()?,
                        whole: whole(pattern).ok()?,
                    }))
                })
                .clone()
        })
    }

    /// Whether the pattern accepts all of `text`.
    pub(crate) fn accepts(&self, text: &str) -> bool {
        self.whole.is_match(text)
    }

    /// A text built from the pattern, with `pick(n)` (in `[0, n)`) making
    /// each choice. It may not match: an assertion such as `\b` adds no text,
    /// so check it with [`Pattern::accepts`].
    pub(crate) fn build(&self, pick: &mut dyn FnMut(usize) -> usize) -> Option<String> {
        let mut out = String::new();
        build(&self.hir, &mut out, pick)?;
        Some(out)
    }
}

fn build(hir: &Hir, out: &mut String, pick: &mut dyn FnMut(usize) -> usize) -> Option<()> {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => {}
        HirKind::Literal(l) => out.push_str(std::str::from_utf8(&l.0).ok()?),
        HirKind::Class(Class::Unicode(c)) => {
            // ASCII when the class has any: regex engines differ on what
            // `\d`, `\w` and `.` take beyond it (C++'s `std::regex` takes
            // ASCII digits only), and a fuzz finding should be about the
            // schema, not the engine.
            let ascii: Vec<(u32, u32)> = c
                .ranges()
                .iter()
                .filter(|r| r.start().is_ascii())
                .map(|r| (r.start() as u32, (r.end() as u32).min(0x7f)))
                .collect();
            let all: Vec<(u32, u32)> = c
                .ranges()
                .iter()
                .map(|r| (r.start() as u32, r.end() as u32))
                .collect();
            let ranges = if ascii.is_empty() { all } else { ascii };
            let (lo, hi) = *ranges.get(pick(ranges.len()))?;
            let at = lo + pick((hi - lo) as usize + 1) as u32;
            // A range across the surrogates has no character there.
            out.push(char::from_u32(at).or(char::from_u32(lo))?);
        }
        HirKind::Class(Class::Bytes(c)) => {
            let ranges = c.ranges();
            let r = ranges.get(pick(ranges.len()))?;
            let span = (r.end() - r.start()) as usize + 1;
            let b = r.start() + pick(span) as u8;
            // Text holds only ASCII from a byte class.
            out.push(char::from(if b.is_ascii() { b } else { r.start() }));
        }
        HirKind::Repetition(r) => {
            let room = r
                .max
                .map_or(EXTRA_REPEATS, |max| (max - r.min).min(EXTRA_REPEATS));
            let extra = if out.len() < MAX_LEN {
                pick(room as usize + 1) as u32
            } else {
                0
            };
            for _ in 0..r.min + extra {
                build(&r.sub, out, pick)?;
            }
        }
        HirKind::Capture(c) => build(&c.sub, out, pick)?,
        HirKind::Concat(hs) => {
            for h in hs {
                build(h, out, pick)?;
            }
        }
        HirKind::Alternation(hs) => build(hs.get(pick(hs.len()))?, out, pick)?,
    }
    Some(())
}
