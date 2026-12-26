//! Value constraints checked on decode (dgtlrift/cddlc#342): a value that
//! breaks one is a `DecodeError` with `constraint` set, at the item's path,
//! as in the other languages.

use cddlc_codegen::CodegenOptions;
use cddlc_ir::{Constraint, IrModule, LiteralValue, Primitive, TypeDef, TypeRef};

use crate::{cbor_from_expr, dart_str, typeref_to_dart};

/// The primitive a type is, under aliases and tags.
fn base_primitive<'a>(ty: &'a TypeRef, module: &'a IrModule) -> Option<&'a Primitive> {
    match ty {
        TypeRef::Primitive(p) => Some(p),
        TypeRef::Tagged(_, inner) => base_primitive(inner, module),
        TypeRef::Named(n) => match module.get(n.as_str()) {
            Some(TypeDef::Alias(a)) => base_primitive(&a.ty, module),
            _ => None,
        },
        TypeRef::Choice(_) => None,
    }
}

fn is_float(p: &Primitive) -> bool {
    matches!(
        p,
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float
    )
}

fn literal_fits(v: &LiteralValue, p: &Primitive) -> bool {
    match v {
        LiteralValue::Bool(_) => matches!(p, Primitive::Bool),
        LiteralValue::Text(_) => matches!(p, Primitive::Tstr),
        LiteralValue::Uint(_) | LiteralValue::Int(_) => {
            matches!(p, Primitive::Uint | Primitive::Int) || is_float(p)
        }
        LiteralValue::Float(_) => is_float(p),
        LiteralValue::Bytes(_) => matches!(p, Primitive::Bstr),
        LiteralValue::Null => false,
    }
}

/// A float as a Dart double literal.
pub(crate) fn dart_float(f: f64) -> String {
    let s = format!("{f:?}");
    if s.contains(['.', 'e', 'E']) || !f.is_finite() {
        s
    } else {
        format!("{s}.0")
    }
}

fn byte_list(b: &[u8]) -> String {
    let items: Vec<String> = b.iter().map(|x| x.to_string()).collect();
    format!("[{}]", items.join(", "))
}

/// A Dart boolean expression that holds when `v`, a value of primitive `p`,
/// meets the constraint; `None` when it doesn't apply.
pub(crate) fn dart_check(c: &Constraint, p: &Primitive, v: &str) -> Option<String> {
    // CDDL's .size on text is its length in UTF-8.
    let len = match p {
        Primitive::Tstr => Some(format!("utf8.encode({v}).length")),
        Primitive::Bstr => Some(format!("{v}.length")),
        _ => None,
    };
    let is_uint = matches!(p, Primitive::Uint);
    let numeric = matches!(p, Primitive::Uint | Primitive::Int) || is_float(p);
    let lt = |inclusive: bool| if inclusive { "<=" } else { "<" };
    let join = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join(" && "));
    // A uint past i64::MAX is held as its bit pattern, a negative int
    // (dgtlrift/cddlc#499): compared unsigned, as these spell out.
    let uge = |lo: u64| {
        if lo <= i64::MAX as u64 {
            format!("({v} < 0 || {v} >= {lo})")
        } else {
            format!("({v} < 0 && {v} >= {})", lo as i64)
        }
    };
    let ule = |hi: u64, inclusive: bool| {
        if hi <= i64::MAX as u64 {
            format!("({v} >= 0 && {v} {} {hi})", lt(inclusive))
        } else {
            format!("({v} >= 0 || {v} {} {})", lt(inclusive), hi as i64)
        }
    };
    match c {
        Constraint::SizeExact(n) => len.map(|l| format!("{l} == {n}")),
        Constraint::SizeRange { min, max } => {
            let l = len?;
            let mut parts = Vec::new();
            if let Some(lo) = min {
                parts.push(format!("{l} >= {lo}"));
            }
            if let Some(hi) = max {
                parts.push(format!("{l} <= {hi}"));
            }
            join(parts)
        }
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } if numeric => {
            let mut parts = Vec::new();
            if let Some(lo) = min.filter(|lo| !(is_uint && *lo <= 0)) {
                parts.push(if is_uint {
                    uge(lo as u64)
                } else {
                    format!("{v} >= {lo}")
                });
            }
            match max {
                // No uint is at or below a negative bound.
                Some(hi) if is_uint && *hi < 0 => return Some("false".into()),
                // A uint past i64::MAX is a negative int: compared unsigned.
                Some(hi) if is_uint => parts.push(ule(*hi as u64, *inclusive)),
                Some(hi) => parts.push(format!("{v} {} {hi}", lt(*inclusive))),
                None => {}
            }
            join(parts)
        }
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } if numeric => {
            // A uint is compared unsigned, its bound as a 64-bit pattern
            // (dgtlrift/cddlc#499). A Dart int (an `int` member) holds up
            // to i64::MAX: no int reaches a lower bound past it, and every
            // one is below an upper bound past it.
            if is_uint {
                let mut parts = Vec::new();
                if let Some(lo) = min.filter(|lo| *lo > 0) {
                    parts.push(uge(lo));
                }
                if let Some(hi) = max {
                    parts.push(ule(*hi, *inclusive));
                }
                return join(parts);
            }
            if min.is_some_and(|lo| lo > i64::MAX as u64) && !is_float(p) {
                return Some("false".into());
            }
            let mut parts = Vec::new();
            if let Some(lo) = min.filter(|lo| *lo > 0) {
                parts.push(format!("{v} >= {lo}"));
            }
            if let Some(hi) = max.filter(|hi| is_float(p) || *hi <= i64::MAX as u64) {
                parts.push(format!("{v} {} {hi}", lt(*inclusive)));
            }
            join(parts)
        }
        Constraint::ValueRangeF64 {
            min,
            max,
            min_inclusive,
            max_inclusive,
        } if is_float(p) => {
            let (ge, le) = cddlc_codegen::float_cmp(*min_inclusive, *max_inclusive);
            let mut parts = Vec::new();
            if let Some(lo) = min {
                parts.push(format!("{v} {ge} {}", dart_float(*lo)));
            }
            if let Some(hi) = max {
                parts.push(format!("{v} {le} {}", dart_float(*hi)));
            }
            join(parts)
        }
        Constraint::Eq(l) if literal_fits(l, p) => Some(equals(l, v, is_uint)),
        Constraint::Ne(l) if literal_fits(l, p) => Some(format!("!({})", equals(l, v, is_uint))),
        // `.bits`: no bit outside the mask is set; the mask's bit 63 is the
        // sign bit of a Dart int.
        Constraint::Bits(bits) if is_uint => Some(format!(
            "({v} & ~{}) == 0",
            cddlc_codegen::bits_mask_u64(bits) as i64
        )),
        Constraint::Bits(bits) if matches!(p, Primitive::Bstr) => Some(format!(
            "_bitsOk({v}, const {})",
            byte_list(&cddlc_codegen::bits_mask_bytes(bits))
        )),
        // `.regexp` (dgtlrift/cddlc#351): all of the text matches, for each
        // pattern `cddlc validate`'s engine can table.
        Constraint::Regexp {
            pattern,
            hook: None,
        } if matches!(p, Primitive::Tstr) => cddlc_codegen::RegexpDfa::new(pattern).map(|_| {
            format!(
                "RegExp({}, unicode: true).hasMatch({v})",
                dart_str(&format!("^(?:{pattern})$"))
            )
        }),
        _ => None,
    }
}

/// `is_uint`: a uint past i64::MAX is held as its bit pattern (dgtlrift/cddlc#499).
fn equals(l: &LiteralValue, v: &str, is_uint: bool) -> String {
    match l {
        LiteralValue::Bool(b) => format!("{v} == {b}"),
        LiteralValue::Text(s) => format!("{v} == {}", dart_str(s)),
        LiteralValue::Uint(n) if *n > i64::MAX as u64 && is_uint => format!("{v} == {}", *n as i64),
        LiteralValue::Uint(n) if *n > i64::MAX as u64 => "false".into(),
        LiteralValue::Uint(n) => format!("{v} == {n}"),
        LiteralValue::Int(n) => format!("{v} == {n}"),
        LiteralValue::Float(f) => format!("{v} == {}", dart_float(*f)),
        LiteralValue::Bytes(b) => format!("_bytesEqual({v}, const {})", byte_list(b)),
        LiteralValue::Null => "true".into(),
    }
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

/// What a constraint asks, as the other languages' errors say it.
fn describe(c: &Constraint) -> String {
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
        } => cddlc_codegen::float_bounds_description(
            "value",
            *min,
            *max,
            *min_inclusive,
            *max_inclusive,
        ),
        Constraint::Eq(v) => format!("must equal {}", literal_text(v)),
        Constraint::Ne(v) => format!("must not equal {}", literal_text(v)),
        Constraint::Regexp { pattern, .. } => format!("must match {pattern}"),
        _ => "constraint violated".into(),
    }
}

fn literal_text(v: &LiteralValue) -> String {
    match v {
        LiteralValue::Text(s) => format!("{s:?}"),
        LiteralValue::Bytes(b) => format!(
            "h'{}'",
            b.iter().map(|x| format!("{x:02x}")).collect::<String>()
        ),
        LiteralValue::Null => "null".into(),
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Uint(n) => n.to_string(),
        LiteralValue::Int(n) => n.to_string(),
        LiteralValue::Float(f) => f.to_string(),
    }
}

/// Reads the item `expr` as a `ty`, then checks `constraints` on the value: a
/// failure is the item's (dgtlrift/cddlc#342). `skip` leaves out the ones
/// checked elsewhere.
pub(crate) fn checked_from_expr(
    ty: &TypeRef,
    constraints: &[Constraint],
    skip: impl Fn(&Constraint) -> bool,
    expr: &str,
    module: &IrModule,
    opts: &CodegenOptions,
) -> String {
    let checks: Vec<String> = match base_primitive(ty, module) {
        Some(p) => constraints
            .iter()
            .filter(|c| !skip(c))
            .filter_map(|c| {
                dart_check(c, p, "v")
                    .map(|ok| format!("(v) => {ok} ? null : {}", dart_str(&describe(c))))
            })
            .collect(),
        None => Vec::new(),
    };
    if checks.is_empty() {
        return cbor_from_expr(ty, expr, module, opts);
    }
    format!(
        "_checked<{}>({expr}, (c) => {}, [{}])",
        typeref_to_dart(ty, opts),
        cbor_from_expr(ty, "c", module, opts),
        checks.join(", ")
    )
}

/// A member's controls as Dart tests of `v`, its decoded value: whether a JSON
/// item fits a record's member when matching by type (dgtlrift/cddlc#134).
pub(crate) fn member_tests(
    ty: &TypeRef,
    constraints: &[Constraint],
    module: &IrModule,
) -> Vec<String> {
    match base_primitive(ty, module) {
        Some(p) => constraints
            .iter()
            .filter_map(|c| dart_check(c, p, "v"))
            .collect(),
        None => Vec::new(),
    }
}
