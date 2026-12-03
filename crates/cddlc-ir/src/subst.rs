//! Generic arguments substituted into a rule's AST, as written: a literal
//! stays a literal (`interval<0>`), so a computed key such as
//! `(BASE .plus 1) => int` (RFC 9165 Figure 1) can still be worked out.

use std::collections::HashMap;

use cddlc_parser::{GroupEntry, MemberKey, MemberKind, Spanned, Type, Type2, TypeOp};

/// Parameter name → the argument's type, as written.
pub type Args = HashMap<String, Type>;

/// `t` with each parameter replaced by its argument.
pub fn ty(t: &Type, args: &Args) -> Type {
    Type {
        choices: t
            .choices
            .iter()
            .map(|c| {
                let mut c = c.clone();
                c.node.base = type2(&c.node.base, args);
                for op in &mut c.node.ops {
                    match op {
                        TypeOp::Range { upper, .. } => *upper = type2(upper, args),
                        TypeOp::Control { operand, .. } => *operand = type2(operand, args),
                    }
                }
                c
            })
            .collect(),
    }
}

/// A parameter used where a `type2` goes: a one-part argument as itself
/// (`1`, `tstr`), any other in parentheses (`(int / tstr)`).
fn type2(t2: &Spanned<Type2>, args: &Args) -> Spanned<Type2> {
    let node = match &t2.node {
        Type2::Typename { name, args: a } if a.is_empty() => match args.get(name.node.as_str()) {
            Some(arg) => match arg.choices.as_slice() {
                [c] if c.node.ops.is_empty() => c.node.base.node.clone(),
                _ => Type2::Group(Spanned::new(
                    GroupEntry {
                        choices: vec![cddlc_parser::GroupChoice {
                            entries: vec![Spanned::new(
                                cddlc_parser::MemberEntry {
                                    occurrence: None,
                                    kind: MemberKind::Type(Spanned::new(arg.clone(), t2.span)),
                                    pragmas: vec![],
                                    doc: None,
                                    source: None,
                                },
                                t2.span,
                            )],
                        }],
                    },
                    t2.span,
                )),
            },
            None => t2.node.clone(),
        },
        Type2::Typename { name, args: a } => Type2::Typename {
            name: name.clone(),
            args: a
                .iter()
                .map(|x| Spanned::new(ty(&x.node, args), x.span))
                .collect(),
        },
        Type2::Map(g) => Type2::Map(Spanned::new(group(&g.node, args), g.span)),
        Type2::Array(g) => Type2::Array(Spanned::new(group(&g.node, args), g.span)),
        Type2::Group(g) => Type2::Group(Spanned::new(group(&g.node, args), g.span)),
        Type2::EnumGroup(g) => Type2::EnumGroup(Spanned::new(group(&g.node, args), g.span)),
        Type2::Tagged { tag, inner } => Type2::Tagged {
            tag: *tag,
            inner: Box::new(Spanned::new(ty(&inner.node, args), inner.span)),
        },
        Type2::TaggedBy { tag, inner } => Type2::TaggedBy {
            tag: Box::new(Spanned::new(ty(&tag.node, args), tag.span)),
            inner: Box::new(Spanned::new(ty(&inner.node, args), inner.span)),
        },
        Type2::SimpleBy(a) => Type2::SimpleBy(Box::new(Spanned::new(ty(&a.node, args), a.span))),
        other => other.clone(),
    };
    Spanned::new(node, t2.span)
}

/// `g` with each parameter replaced, in its members' keys and values.
pub fn group(g: &GroupEntry, args: &Args) -> GroupEntry {
    GroupEntry {
        choices: g
            .choices
            .iter()
            .map(|gc| cddlc_parser::GroupChoice {
                entries: gc
                    .entries
                    .iter()
                    .map(|e| {
                        let mut e = e.clone();
                        e.node.kind = match &e.node.kind {
                            MemberKind::KeyValue { key, value, cut } => MemberKind::KeyValue {
                                key: match &key.node {
                                    MemberKey::Type(t) => {
                                        Spanned::new(MemberKey::Type(ty(t, args)), key.span)
                                    }
                                    _ => key.clone(),
                                },
                                value: Spanned::new(ty(&value.node, args), value.span),
                                cut: *cut,
                            },
                            MemberKind::Type(t) => {
                                MemberKind::Type(Spanned::new(ty(&t.node, args), t.span))
                            }
                        };
                        e
                    })
                    .collect(),
            })
            .collect(),
    }
}
