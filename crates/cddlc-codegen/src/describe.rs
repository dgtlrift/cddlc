//! Types, literals and controls as CDDL writes them, for decode errors that
//! say what was expected (dgtlrift/cddlc#164).

use cddlc_ir::{Constraint, EnumVariant, LiteralValue, Primitive, TypeRef};

/// A literal as CDDL writes it: `"ok"`, `1`, `-2`, `1.5`, `true`, `nil`,
/// `h'01ff'`.
pub fn cddl_literal_text(v: &LiteralValue) -> String {
    match v {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Null => "nil".into(),
        LiteralValue::Uint(n) => n.to_string(),
        LiteralValue::Int(n) => n.to_string(),
        LiteralValue::Float(f) => format!("{f:?}"),
        LiteralValue::Bytes(b) => {
            let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
            format!("h'{hex}'")
        }
        LiteralValue::Text(t) => format!("{t:?}"),
    }
}

/// A type as CDDL writes it: `uint`, `step`, `#6.1(tstr)`, `bool / result`.
pub fn cddl_type_text(ty: &TypeRef) -> String {
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Bool => "bool",
            Primitive::Null => "nil",
            Primitive::Undefined => "undefined",
            Primitive::Uint => "uint",
            Primitive::Int => "int",
            Primitive::Float16 => "float16",
            Primitive::Float32 => "float32",
            Primitive::Float64 => "float64",
            Primitive::Float => "float",
            Primitive::Bstr => "bstr",
            Primitive::Tstr => "tstr",
            Primitive::Any => "any",
        }
        .into(),
        TypeRef::Named(n) => n.to_string(),
        TypeRef::Tagged(tag, inner) => format!("#6.{}({})", tag.0, cddl_type_text(inner)),
        TypeRef::Choice(alts) => alts
            .iter()
            .map(cddl_type_text)
            .collect::<Vec<_>>()
            .join(" / "),
    }
}

/// An enum variant as CDDL writes it: its literal (`"ok"`) or its type.
pub fn cddl_variant_text(v: &EnumVariant) -> String {
    v.constraints
        .iter()
        .find_map(|c| match c {
            Constraint::Eq(l) => Some(cddl_literal_text(l)),
            _ => None,
        })
        .unwrap_or_else(|| cddl_type_text(&v.ty))
}

fn bounds<T: std::fmt::Display>(
    what: &str,
    min: Option<T>,
    max: Option<T>,
    inclusive: bool,
) -> String {
    let le = if inclusive { "<=" } else { "<" };
    match (min, max) {
        (Some(lo), Some(hi)) => format!("{what} must be >= {lo} and {le} {hi}"),
        (Some(lo), None) => format!("{what} must be >= {lo}"),
        (None, Some(hi)) => format!("{what} must be {le} {hi}"),
        (None, None) => format!("{what} out of range"),
    }
}

/// A float range, as an error says what it wanted: `value must be > 0.0`.
/// Either bound can be exclusive (dgtlrift/cddlc#360).
pub fn float_bounds_description(
    what: &str,
    min: Option<f64>,
    max: Option<f64>,
    min_inclusive: bool,
    max_inclusive: bool,
) -> String {
    let ge = if min_inclusive { ">=" } else { ">" };
    let le = if max_inclusive { "<=" } else { "<" };
    match (min, max) {
        (Some(lo), Some(hi)) => format!("{what} must be {ge} {lo:?} and {le} {hi:?}"),
        (Some(lo), None) => format!("{what} must be {ge} {lo:?}"),
        (None, Some(hi)) => format!("{what} must be {le} {hi:?}"),
        (None, None) => format!("{what} out of range"),
    }
}

/// A control, as an error says what it wanted: `value must be <= 5`.
pub fn constraint_description(c: &Constraint) -> String {
    match c {
        Constraint::SizeExact(n) => format!("length must be {n}"),
        Constraint::SizeRange { min, max } => bounds("length", *min, *max, true),
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } => bounds("value", *min, *max, *inclusive),
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } => bounds("value", *min, *max, *inclusive),
        Constraint::ValueRangeF64 {
            min,
            max,
            min_inclusive,
            max_inclusive,
        } => float_bounds_description("value", *min, *max, *min_inclusive, *max_inclusive),
        Constraint::Eq(v) => format!("must equal {}", cddl_literal_text(v)),
        Constraint::Ne(v) => format!("must not equal {}", cddl_literal_text(v)),
        Constraint::Regexp { pattern, .. } => format!("must match {pattern:?}"),
        Constraint::Bits(b) => format!(
            "only bits {} may be set",
            b.iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => "constraint violated".into(),
    }
}

/// A map member's key as a step of a decode error's path: `.name`,
/// `["a b"]`, or `[1]` for an integer key (in JSON, an integer key is text).
pub fn path_step(key: &cddlc_ir::FieldKey, json: bool) -> String {
    let text = |t: &str| {
        let ident = t
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if ident {
            format!(".{t}")
        } else {
            format!("[{}]", json_quote(t))
        }
    };
    match key {
        cddlc_ir::FieldKey::Text(t) => text(t),
        cddlc_ir::FieldKey::Int(n) if !json => format!("[{n}]"),
        cddlc_ir::FieldKey::Uint(n) if !json => format!("[{n}]"),
        cddlc_ir::FieldKey::Int(n) => text(&n.to_string()),
        cddlc_ir::FieldKey::Uint(n) => text(&n.to_string()),
    }
}

/// `s` as a JSON string: `"`, `\\` and control characters escaped, every other
/// character as itself; a path's quoted key, the same in every language
/// (dgtlrift/cddlc#164).
pub fn json_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
