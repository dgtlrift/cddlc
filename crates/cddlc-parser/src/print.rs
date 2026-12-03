//! CDDL text from the AST: a module's rules as basic CDDL (RFC 8610, with RFC
//! 9682's syntax), as `cddlc flatten` prints them once imports and directives
//! are carried out (draft-ietf-cbor-cddl-modules, dgtlrift/cddlc#112).
//!
//! The text parses back to the same rules: maps and arrays of more than one
//! member are written one member a line, everything else on one.

use crate::ast::{
    CtlOp, GroupEntry, MemberKey, MemberKind, Occurrence, Rule, RuleKind, Type, Type1, Type2,
    TypeOp, Value,
};

/// The rules, one after another, each ending in a newline.
pub fn rules<'a>(rules: impl IntoIterator<Item = &'a Rule>) -> String {
    let mut out = String::new();
    for r in rules {
        out.push_str(&rule(r));
        out.push('\n');
    }
    out
}

/// One rule: `name<params> = type`, `/=`, `//=`, or a group in parentheses.
pub fn rule(r: &Rule) -> String {
    let mut out = r.name.node.0.to_string();
    if !r.generic_params.is_empty() {
        let params: Vec<&str> = r.generic_params.iter().map(|p| p.node.0.as_str()).collect();
        out.push_str(&format!("<{}>", params.join(", ")));
    }
    match &r.kind {
        RuleKind::Type { ty: t, extend } => {
            // An extension with a group of members adds a group choice (`//=`).
            let group = matches!(t.node.choices.as_slice(), [c] if c.node.ops.is_empty()
                && matches!(&c.node.base.node, Type2::Group(g) if !is_one_type(&g.node)));
            out.push_str(match (extend, group) {
                (false, _) => " = ",
                (true, true) => " //= ",
                (true, false) => " /= ",
            });
            out.push_str(&ty(&t.node, 0));
        }
        RuleKind::Group { group: g, extend } => {
            out.push_str(if *extend { " //= " } else { " = " });
            // A right side that starts with `(` is read as a group: one type
            // (`(bstr .cbor I) / bstr`, `((a: int))`) prints as it was written.
            match g.node.choices.as_slice() {
                [c] if matches!(c.entries.as_slice(), [e] if e.node.occurrence.is_none()
                    && matches!(e.node.kind, MemberKind::Type(_))) =>
                {
                    let MemberKind::Type(t) = &c.entries[0].node.kind else {
                        unreachable!()
                    };
                    let text = ty(&t.node, 0);
                    if text.starts_with('(') {
                        out.push_str(&text);
                    } else {
                        out.push_str(&format!("({text})"));
                    }
                }
                _ => out.push_str(&bracketed('(', ')', &g.node, 0)),
            }
        }
    }
    out
}

/// A group of one type and nothing else: `(uint)`, `(a / b)`.
fn is_one_type(g: &GroupEntry) -> bool {
    matches!(g.choices.as_slice(), [c] if matches!(c.entries.as_slice(),
        [e] if e.node.occurrence.is_none() && matches!(e.node.kind, MemberKind::Type(_))))
}

/// A type: its choices separated by ` / `.
pub fn ty(t: &Type, indent: usize) -> String {
    t.choices
        .iter()
        .map(|c| type1(&c.node, indent))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn type1(t: &Type1, indent: usize) -> String {
    let mut out = type2(&t.base.node, indent);
    for op in &t.ops {
        match op {
            TypeOp::Range { upper, inclusive } => {
                out.push_str(if *inclusive { ".." } else { "..." });
                out.push_str(&type2(&upper.node, indent));
            }
            TypeOp::Control { op, operand } => {
                out.push_str(&format!(" .{} ", control(&op.node)));
                out.push_str(&type2(&operand.node, indent));
            }
        }
    }
    out
}

fn control(op: &CtlOp) -> &str {
    match op {
        CtlOp::Size => "size",
        CtlOp::Bits => "bits",
        CtlOp::Regexp => "regexp",
        CtlOp::Cbor => "cbor",
        CtlOp::CborSeq => "cborseq",
        CtlOp::Within => "within",
        CtlOp::And => "and",
        CtlOp::Lt => "lt",
        CtlOp::Le => "le",
        CtlOp::Gt => "gt",
        CtlOp::Ge => "ge",
        CtlOp::Eq => "eq",
        CtlOp::Ne => "ne",
        CtlOp::Default => "default",
        CtlOp::Other(name) => name,
    }
}

fn type2(t: &Type2, indent: usize) -> String {
    match t {
        Type2::Value(v) => value(v),
        Type2::Typename { name, args } => format!("{}{}", name.node.0, generic_args(args, indent)),
        Type2::Map(g) => bracketed('{', '}', &g.node, indent),
        Type2::Array(g) => bracketed('[', ']', &g.node, indent),
        Type2::Group(g) => bracketed('(', ')', &g.node, indent),
        Type2::Unwrap(name) => format!("~{}", name.node.0),
        Type2::EnumGroup(g) => format!("&{}", bracketed('(', ')', &g.node, indent)),
        Type2::EnumTypename { name, args } => {
            format!("&{}{}", name.node.0, generic_args(args, indent))
        }
        Type2::Tagged { tag, inner } => format!("#6.{tag}({})", ty(&inner.node, indent)),
        Type2::TaggedBy { tag, inner } => {
            format!(
                "#6.<{}>({})",
                ty(&tag.node, indent),
                ty(&inner.node, indent)
            )
        }
        Type2::SimpleBy(arg) => format!("#7.<{}>", ty(&arg.node, indent)),
        Type2::MajorType(mt, None) => format!("#{mt}"),
        Type2::MajorType(mt, Some(ai)) => format!("#{mt}.{ai}"),
        Type2::Any => "#".into(),
    }
}

fn generic_args(args: &[crate::ast::Spanned<Type>], indent: usize) -> String {
    if args.is_empty() {
        return String::new();
    }
    let a: Vec<String> = args.iter().map(|a| ty(&a.node, indent)).collect();
    format!("<{}>", a.join(", "))
}

/// A group in brackets: on one line, or one member a line for a map or
/// array of more than one.
fn bracketed(open: char, close: char, g: &GroupEntry, indent: usize) -> String {
    let members: usize = g.choices.iter().map(|c| c.entries.len()).sum();
    let multiline = open != '(' && (members > 1 || g.choices.len() > 1);
    if !multiline {
        return format!("{open}{}{close}", group_inline(g, indent));
    }
    let pad = "  ".repeat(indent + 1);
    let mut out = format!("{open}\n");
    for (i, choice) in g.choices.iter().enumerate() {
        if i > 0 {
            out.push_str(&format!("{pad}//\n"));
        }
        for e in &choice.entries {
            out.push_str(&pad);
            out.push_str(&member(&e.node, indent + 1));
            out.push_str(",\n");
        }
    }
    out.push_str(&"  ".repeat(indent));
    out.push(close);
    out
}

fn group_inline(g: &GroupEntry, indent: usize) -> String {
    g.choices
        .iter()
        .map(|c| {
            c.entries
                .iter()
                .map(|e| member(&e.node, indent))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect::<Vec<_>>()
        .join(" // ")
}

fn member(e: &crate::ast::MemberEntry, indent: usize) -> String {
    let mut out = match &e.occurrence {
        None => String::new(),
        Some(o) => match &o.node {
            Occurrence::Optional => "? ".into(),
            Occurrence::ZeroOrMore => "* ".into(),
            Occurrence::OneOrMore => "+ ".into(),
            Occurrence::Bounded { min, max } => format!(
                "{}*{} ",
                min.map(|n| n.to_string()).unwrap_or_default(),
                max.map(|n| n.to_string()).unwrap_or_default()
            ),
        },
    };
    match &e.kind {
        // `arrow`: the key was written with `=>`, not `:`.
        MemberKind::KeyValue {
            key,
            value: v,
            cut: arrow,
        } => {
            match &key.node {
                MemberKey::Bareword(id) => out.push_str(&format!("{}: ", id.0)),
                MemberKey::Value(val) if *arrow => out.push_str(&format!("{} => ", value(val))),
                MemberKey::Value(val) => out.push_str(&format!("{}: ", value(val))),
                MemberKey::Type(t) => {
                    // A key that is a choice needs parentheses: `(a / b) => x`.
                    let k = ty(t, indent);
                    let k = if t.choices.len() > 1 {
                        format!("({k})")
                    } else {
                        k
                    };
                    out.push_str(&k);
                    out.push_str(" => ");
                }
            }
            out.push_str(&ty(&v.node, indent));
        }
        // `[+ (tstr / int)]` is `[+ tstr / int]`: a member's type in parentheses.
        MemberKind::Type(t) => match t.node.choices.as_slice() {
            [c] if c.node.ops.is_empty() => match &c.node.base.node {
                Type2::Group(g) if is_one_type(&g.node) => {
                    out.push_str(&group_inline(&g.node, indent))
                }
                _ => out.push_str(&ty(&t.node, indent)),
            },
            _ => out.push_str(&ty(&t.node, indent)),
        },
    }
    out
}

/// A literal as CDDL writes it: text and bytes with their escapes (RFC 9682).
pub fn value(v: &Value) -> String {
    match v {
        Value::Uint(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => {
            let s = format!("{f:?}");
            match s.find('e') {
                Some(e) if !s[..e].contains('.') => format!("{}.0{}", &s[..e], &s[e..]),
                _ => s,
            }
        }
        Value::Text(t) => format!("\"{}\"", escaped(t, '"')),
        Value::Bytes(b) => match std::str::from_utf8(b) {
            // Text a byte string literal can hold: as text, with \n left as it is.
            Ok(t) if t.chars().all(|c| c == '\n' || !is_control(c)) => {
                format!("'{}'", escaped(t, '\''))
            }
            _ => format!(
                "h'{}'",
                b.iter().map(|x| format!("{x:02x}")).collect::<String>()
            ),
        },
    }
}

fn is_control(c: char) -> bool {
    (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32))
}

fn escaped(t: &str, quote: char) -> String {
    let mut out = String::new();
    for c in t.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            '\n' if quote == '\'' => out.push('\n'),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if is_control(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
