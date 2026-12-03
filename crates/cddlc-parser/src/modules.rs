//! The CDDL module structure directives (draft-ietf-cbor-cddl-modules,
//! dgtlrift/cddlc#112): `;# import` and `;# include` lines, which basic CDDL
//! reads as comments, and the rule references a loader follows and renames
//! to carry them out.
//!
//! ```text
//! ;# import rfc9052
//! ;# import rfc9052 as cose
//! ;# include label, values from rfc9052
//! ;# import cose.empty_or_serialized_map from rfc9052 as cose
//! ```

use std::collections::BTreeSet;

use smol_str::SmolStr;

use crate::ast::{GroupEntry, Ident, MemberKey, MemberKind, Rule, RuleKind, Type, Type2, TypeOp};

/// `import` or `include`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectiveKind {
    /// Only the rules the importing module uses, and theirs, transitively.
    Import,
    /// Every rule of the module, or exactly the ones named.
    Include,
}

/// One `;# import` / `;# include` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directive {
    pub kind: DirectiveKind,
    /// The rules named before `from`, as written (with or without the `as`
    /// prefix); `None` without a `from` clause. `*` names every rule.
    pub names: Option<Vec<String>>,
    /// The module: a file name such as `rfc9052` (found with or without
    /// `.cddl`).
    pub module: String,
    /// The `as` namespace: each rule brought in is named `<ns>.<rule>`.
    pub namespace: Option<String>,
    /// The line it's on, from 1.
    pub line: usize,
}

/// The directives in a CDDL source: lines that start with `;#`. A `;#` line
/// whose first word isn't `import` or `include` is left alone, as a comment.
pub fn directives(src: &str) -> Result<Vec<Directive>, String> {
    let mut out = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let Some(rest) = raw.strip_prefix(";#") else {
            continue;
        };
        let line = i + 1;
        let words: Vec<&str> = rest
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|w| !w.is_empty())
            .collect();
        let kind = match words.first() {
            Some(&"import") => DirectiveKind::Import,
            Some(&"include") => DirectiveKind::Include,
            _ => continue,
        };
        let err = |why: &str| format!("line {line}: `{}`: {why}", raw.trim_end());
        let words = &words[1..];
        let (names, rest) = match words.iter().position(|w| *w == "from") {
            Some(0) => return Err(err("no rule names before `from`")),
            Some(f) => (
                Some(words[..f].iter().map(|w| w.to_string()).collect()),
                &words[f + 1..],
            ),
            None => (None, words),
        };
        let (module, namespace) = match rest {
            [m] => (*m, None),
            [m, "as", ns] => (*m, Some(ns.to_string())),
            [] => return Err(err("no module named")),
            _ => return Err(err("expected `<module>` or `<module> as <namespace>`")),
        };
        if !module
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        {
            return Err(err(
                "a module is a file name of letters, digits, `-`, `.` and `_`",
            ));
        }
        out.push(Directive {
            kind,
            names,
            module: module.to_owned(),
            namespace,
            line,
        });
    }
    Ok(out)
}

/// The rule names a rule refers to: type names, unwrapped (`~g`) and
/// enumerated (`&g`) groups, and group members. Its own generic parameters
/// aren't references.
pub fn references(rule: &Rule) -> BTreeSet<SmolStr> {
    let mut out = BTreeSet::new();
    let mut r = rule.clone();
    rename_references(&mut r, &mut |name| {
        out.insert(name.clone());
        None
    });
    out
}

/// Renames the rule names a rule refers to: `f` gives a name's new name, or
/// `None` to leave it. The rule's own name and generic parameters stay.
pub fn rename_references(rule: &mut Rule, f: &mut dyn FnMut(&SmolStr) -> Option<SmolStr>) {
    let params: Vec<SmolStr> = rule
        .generic_params
        .iter()
        .map(|p| p.node.0.clone())
        .collect();
    let mut g = |id: &mut Ident| {
        if !params.contains(&id.0) {
            if let Some(n) = f(&id.0) {
                id.0 = n;
            }
        }
    };
    match &mut rule.kind {
        RuleKind::Type { ty, .. } => walk_type(&mut ty.node, &mut g),
        RuleKind::Group { group, .. } => walk_entry_kind(&mut group.node, &mut g),
    }
}

fn walk_type(t: &mut Type, f: &mut dyn FnMut(&mut Ident)) {
    for c in &mut t.choices {
        walk_type2(&mut c.node.base.node, f);
        for op in &mut c.node.ops {
            match op {
                TypeOp::Range { upper, .. } => walk_type2(&mut upper.node, f),
                TypeOp::Control { operand, .. } => walk_type2(&mut operand.node, f),
            }
        }
    }
}

fn walk_type2(t: &mut Type2, f: &mut dyn FnMut(&mut Ident)) {
    match t {
        Type2::Typename { name, args } | Type2::EnumTypename { name, args } => {
            f(&mut name.node);
            for a in args {
                walk_type(&mut a.node, f);
            }
        }
        Type2::Unwrap(name) => f(&mut name.node),
        Type2::Map(g) | Type2::Array(g) | Type2::Group(g) | Type2::EnumGroup(g) => {
            walk_group(&mut g.node, f)
        }
        Type2::Tagged { inner, .. } => walk_type(&mut inner.node, f),
        Type2::TaggedBy { tag, inner } => {
            walk_type(&mut tag.node, f);
            walk_type(&mut inner.node, f);
        }
        Type2::SimpleBy(arg) => walk_type(&mut arg.node, f),
        Type2::Value(_) | Type2::MajorType(..) | Type2::Any => {}
    }
}

fn walk_group(g: &mut GroupEntry, f: &mut dyn FnMut(&mut Ident)) {
    for choice in &mut g.choices {
        for e in &mut choice.entries {
            match &mut e.node.kind {
                MemberKind::KeyValue { key, value, .. } => {
                    if let MemberKey::Type(t) = &mut key.node {
                        walk_type(t, f);
                    }
                    walk_type(&mut value.node, f);
                }
                MemberKind::Type(t) => walk_type(&mut t.node, f),
            }
        }
    }
}

/// A group rule's body is one entry of a group.
fn walk_entry_kind(g: &mut crate::ast::GroupEntry, f: &mut dyn FnMut(&mut Ident)) {
    walk_group(g, f)
}
