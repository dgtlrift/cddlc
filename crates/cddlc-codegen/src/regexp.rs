//! A text that a `.regexp` constraint accepts, for generated test values
//! (C# and C++ check `.regexp` with their own regex engines).

use regex_syntax::hir::{Class, Hir, HirKind, Look};

/// The shortest text `pattern` accepts as a whole (CDDL's `.regexp` matches
/// the entire text, as XSD's do): each repetition at its minimum, an
/// alternation's first branch, a class's first character. `None` when the
/// pattern doesn't parse or the text it builds isn't accepted.
pub fn regexp_sample(pattern: &str) -> Option<String> {
    let hir = regex_syntax::Parser::new().parse(pattern).ok()?;
    let mut out = String::new();
    build(&hir, &mut out)?;
    let re = regex::Regex::new(&format!(r"\A(?:{pattern})\z")).ok()?;
    re.is_match(&out).then_some(out)
}

fn build(hir: &Hir, out: &mut String) -> Option<()> {
    match hir.kind() {
        HirKind::Empty => {}
        HirKind::Literal(l) => out.push_str(std::str::from_utf8(&l.0).ok()?),
        HirKind::Class(Class::Unicode(c)) => out.push(c.ranges().first()?.start()),
        HirKind::Class(Class::Bytes(c)) => out.push(char::from(c.ranges().first()?.start())),
        // Anchors and word boundaries add no text.
        HirKind::Look(
            Look::Start | Look::End | Look::StartLF | Look::EndLF | Look::StartCRLF | Look::EndCRLF,
        ) => {}
        HirKind::Look(_) => {}
        HirKind::Repetition(r) => {
            for _ in 0..r.min {
                build(&r.sub, out)?;
            }
        }
        HirKind::Capture(c) => build(&c.sub, out)?,
        HirKind::Concat(hs) => {
            for h in hs {
                build(h, out)?;
            }
        }
        HirKind::Alternation(hs) => build(hs.first()?, out)?,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::regexp_sample;

    #[test]
    fn samples_match_their_pattern() {
        assert_eq!(regexp_sample("[a-z]+[0-9]*").as_deref(), Some("a"));
        assert_eq!(regexp_sample("ab|cd").as_deref(), Some("ab"));
        assert_eq!(regexp_sample(r"\d{3}-\d{4}").as_deref(), Some("000-0000"));
        assert_eq!(regexp_sample("(foo)?bar").as_deref(), Some("bar"));
        assert!(regexp_sample("[").is_none());
    }
}

/// A test value that meets a primitive member's constraints, for a backend
/// to write in its own syntax.
#[derive(Debug, Clone, PartialEq)]
pub enum SampleValue {
    Uint(u64),
    Int(i64),
    Float(f64),
    Text(String),
}

/// A value of `p` meeting `constraints`, when they ask for one other than a
/// plain default: a range's lower bound (or its upper, when it has only
/// that), a text `.size`'s length, a `.regexp`'s [`regexp_sample`]. `None`
/// when there's no such constraint.
pub fn constrained_sample(
    p: &cddlc_ir::Primitive,
    constraints: &[cddlc_ir::Constraint],
) -> Option<SampleValue> {
    use cddlc_ir::{Constraint, Primitive};
    match p {
        Primitive::Tstr => {
            if let Some(s) = constraints.iter().find_map(|c| match c {
                Constraint::Regexp { pattern, .. } => regexp_sample(pattern),
                _ => None,
            }) {
                return Some(SampleValue::Text(s));
            }
            constraints.iter().find_map(|c| match c {
                Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. } => {
                    Some(SampleValue::Text("a".repeat(*n)))
                }
                _ => None,
            })
        }
        // A `uint`'s bounds may be an int range (`.le 10`) or, past i64, a
        // uint range; and an `int`'s the same.
        Primitive::Uint | Primitive::Int => {
            let (lo, hi, inclusive) = constraints.iter().find_map(|c| match c {
                Constraint::ValueRangeInt {
                    min,
                    max,
                    inclusive,
                } => Some((min.map(i128::from), max.map(i128::from), *inclusive)),
                Constraint::ValueRangeUint {
                    min,
                    max,
                    inclusive,
                } => Some((min.map(i128::from), max.map(i128::from), *inclusive)),
                _ => None,
            })?;
            let v = match (lo, hi) {
                (Some(lo), _) => lo,
                (None, Some(hi)) if inclusive => hi,
                (None, Some(hi)) => hi - 1,
                (None, None) => return None,
            };
            if matches!(p, Primitive::Uint) {
                Some(SampleValue::Uint(u64::try_from(v.max(0)).ok()?))
            } else {
                Some(SampleValue::Int(i64::try_from(v).ok()?))
            }
        }
        Primitive::Float | Primitive::Float16 | Primitive::Float32 | Primitive::Float64 => {
            cddlc_ir::float_range_sample(constraints, 0.0).map(SampleValue::Float)
        }
        _ => None,
    }
}

/// Text for a test value that meets the `.regexp` among `constraints`
/// (generated code checks it on decode, dgtlrift/cddlc#351): its
/// [`regexp_sample`], when it has one.
pub fn regexp_text_sample(constraints: &[cddlc_ir::Constraint]) -> Option<String> {
    constraints.iter().find_map(|c| match c {
        cddlc_ir::Constraint::Regexp { pattern, .. } => regexp_sample(pattern),
        _ => None,
    })
}

/// Text the `.regexp` among `constraints` rejects, for a test that a
/// validator does: the first of a few short strings it doesn't match, when
/// its pattern is one [`cddlc_ir::regexp_dfa::RegexpDfa`] takes.
pub fn regexp_text_mismatch(constraints: &[cddlc_ir::Constraint]) -> Option<String> {
    constraints.iter().find_map(|c| match c {
        cddlc_ir::Constraint::Regexp { pattern, .. } => {
            let dfa = cddlc_ir::regexp_dfa::RegexpDfa::new(pattern)?;
            ["", "!", " ", "~", "0", "a", "\u{1}"]
                .into_iter()
                .find(|t| !dfa.matches(t.as_bytes()))
                .map(str::to_owned)
        }
        _ => None,
    })
}

/// An I-Regexp (RFC 9485) `pattern` as a JavaScript one with the `u` flag:
/// the same, but `\-` outside a class is `-`, an escape the `u` flag refuses.
pub fn regexp_for_javascript(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut in_class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('-') if !in_class => out.push('-'),
                Some(e) => {
                    out.push('\\');
                    out.push(e);
                }
                None => out.push('\\'),
            },
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod javascript_tests {
    use super::regexp_for_javascript;

    #[test]
    fn a_hyphen_escape_outside_a_class_is_a_hyphen() {
        assert_eq!(
            regexp_for_javascript(r"[0-9]+(\-[0-9]+)?[\-a]\."),
            r"[0-9]+(-[0-9]+)?[\-a]\."
        );
    }
}

/// Whether `text` meets the `.regexp` and `.size` among `constraints` (the
/// others don't apply to text).
pub fn text_meets(text: &str, constraints: &[cddlc_ir::Constraint]) -> bool {
    use cddlc_ir::Constraint;
    constraints.iter().all(|c| match c {
        Constraint::Regexp { pattern, .. } => {
            regex::Regex::new(&format!(r"\A(?:{pattern})\z")).map_or(true, |re| re.is_match(text))
        }
        Constraint::SizeExact(n) => text.len() == *n,
        Constraint::SizeRange { min, max } => {
            min.is_none_or(|m| text.len() >= m) && max.is_none_or(|m| text.len() <= m)
        }
        _ => true,
    })
}

/// The `n`th text key (from 0) for test entries of `s`'s `i`th member with a
/// computed key (`rest` is 0): keys that meet its `.regexp` and `.size`, that
/// no named member has, and that no earlier text-keyed member takes, so
/// decoding gives them back to the same member (dgtlrift/cddlc#136). Keys
/// that only an earlier member would take when there are too few, then
/// `other-key-<n>`.
pub fn rest_text_key(s: &cddlc_ir::StructDef, i: usize, n: usize) -> String {
    use cddlc_ir::{Constraint, FieldKey, Primitive, TypeRef};
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    let Some(r) = rests.get(i) else {
        return format!("other-key-{n}");
    };
    let mut bases: Vec<String> = Vec::new();
    bases.extend(regexp_text_sample(&r.key_constraints));
    bases.push("other-key".to_owned());
    for c in &r.key_constraints {
        match c {
            Constraint::SizeExact(k) => bases.push("k".repeat(*k)),
            Constraint::SizeRange { min, max } => {
                bases.push("k".repeat(min.unwrap_or(1)));
                bases.extend(max.map(|k| "k".repeat(k)));
            }
            _ => {}
        }
    }
    // Each base, then each with its last letter changed or a letter added.
    let mut tries = bases.clone();
    for l in 'a'..='z' {
        for b in &bases {
            let mut changed: String = b
                .chars()
                .take(b.chars().count().saturating_sub(1))
                .collect();
            changed.push(l);
            tries.push(changed);
            tries.push(format!("{b}{l}"));
        }
    }
    let named = |t: &str| {
        s.fields
            .iter()
            .any(|f| matches!(&f.key, FieldKey::Text(k) if k.as_str() == t))
    };
    let taken_earlier = |t: &str| {
        rests[..i].iter().any(|e| {
            matches!(e.key_ty, TypeRef::Primitive(Primitive::Tstr))
                && text_meets(t, &e.key_constraints)
        })
    };
    let mut fits: Vec<&String> = Vec::new();
    for t in &tries {
        if text_meets(t, &r.key_constraints) && !named(t) && !fits.contains(&t) {
            fits.push(t);
        }
    }
    let (free, taken): (Vec<_>, Vec<_>) = fits.into_iter().partition(|t| !taken_earlier(t));
    free.into_iter()
        .chain(taken)
        .nth(n)
        .cloned()
        .unwrap_or_else(|| format!("other-key-{n}"))
}
