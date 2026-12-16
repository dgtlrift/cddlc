//! Schema outputs for cddlc (dgtlrift/cddlc#117): the JSON side of a CDDL
//! schema, as
//!
//! - **JSON Schema** (draft 2020-12): `--lang json-schema`, one file with a
//!   `$defs` entry per type;
//! - **Zod** (TypeScript): `--lang zod`, a package with a Zod schema and an
//!   inferred type per type, for runtime validation without a codec.
//!
//! Both follow the JSON mapping the other backends use: a byte string is
//! base64url text without padding, an integer map key is its decimal text, a
//! record is an array, and JSON has no tags.

mod json;
mod json_schema;
mod zod;

pub use json_schema::JsonSchemaBackend;
pub use zod::ZodBackend;

use std::collections::{HashMap, HashSet};

use cddlc_ir::{Constraint, IrModule, LiteralValue, Occurrence, Primitive, TypeDef, TypeRef};

/// The types each type refers to by name.
fn references(module: &IrModule) -> HashMap<String, Vec<String>> {
    fn walk(ty: &TypeRef, out: &mut Vec<String>) {
        match ty {
            TypeRef::Named(n) => out.push(n.to_string()),
            TypeRef::Tagged(_, inner) => walk(inner, out),
            TypeRef::Choice(cs) => cs.iter().for_each(|c| walk(c, out)),
            TypeRef::Primitive(_) => {}
        }
    }
    let mut refs = HashMap::new();
    for (name, def) in &module.types {
        let mut out = Vec::new();
        match def {
            TypeDef::Struct(s) => {
                for f in &s.fields {
                    walk(&f.ty, &mut out);
                }
                for r in s.rest.iter().chain(&s.more_rests) {
                    walk(&r.key_ty, &mut out);
                    walk(&r.val_ty, &mut out);
                }
            }
            TypeDef::Enum(e) => e.variants.iter().for_each(|v| walk(&v.ty, &mut out)),
            TypeDef::Array(a) => walk(&a.element, &mut out),
            TypeDef::Map(m) => {
                walk(&m.key_ty, &mut out);
                walk(&m.val_ty, &mut out);
            }
            TypeDef::Alias(a) => walk(&a.ty, &mut out),
        }
        refs.insert(name.to_string(), out);
    }
    refs
}

/// The types that reach themselves through their references (a tree's node).
fn recursive_types(module: &IrModule) -> HashSet<String> {
    let refs = references(module);
    let mut out = HashSet::new();
    for start in refs.keys() {
        let mut seen = HashSet::new();
        let mut work: Vec<&String> = refs[start].iter().collect();
        while let Some(n) = work.pop() {
            if n == start {
                out.insert(start.clone());
                break;
            }
            if seen.insert(n.clone()) {
                if let Some(next) = refs.get(n) {
                    work.extend(next.iter());
                }
            }
        }
    }
    out
}

/// The other alternative of a choice of one type and `null`.
fn or_null(cs: &[TypeRef]) -> Option<&TypeRef> {
    let is_null = |t: &TypeRef| matches!(t, TypeRef::Primitive(Primitive::Null));
    match cs {
        [a, b] if is_null(b) && !is_null(a) => Some(a),
        [a, b] if is_null(a) && !is_null(b) => Some(b),
        _ => None,
    }
}

/// The primitive under tags, if `ty` is one.
fn base_primitive(ty: &TypeRef) -> Option<&Primitive> {
    match ty {
        TypeRef::Primitive(p) => Some(p),
        TypeRef::Tagged(_, inner) => base_primitive(inner),
        _ => None,
    }
}

fn is_float(p: &Primitive) -> bool {
    matches!(
        p,
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float
    )
}

/// A literal as JSON: bytes are base64url text without padding.
fn literal_json(v: &LiteralValue) -> json::J {
    use json::J;
    match v {
        LiteralValue::Bool(b) => J::Bool(*b),
        LiteralValue::Null => J::Null,
        LiteralValue::Uint(n) => J::Num(n.to_string()),
        LiteralValue::Int(n) => J::Num(n.to_string()),
        LiteralValue::Float(f) => J::Num(float_text(*f)),
        LiteralValue::Bytes(b) => J::Str(base64url(b)),
        LiteralValue::Text(t) => J::Str(t.clone()),
    }
}

fn float_text(f: f64) -> String {
    if f.is_finite() {
        format!("{f:?}")
    } else {
        // JSON has no NaN or infinity.
        "null".into()
    }
}

/// Bytes as base64url text without padding.
fn base64url(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in b.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, &c| (n << 8) | c as u32) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// The length of `n` bytes as base64url text without padding.
fn base64url_len(n: usize) -> usize {
    (n * 4).div_ceil(3)
}

/// The bounds a `.size` constraint puts on a value's length, in bytes.
fn size_bounds(constraints: &[Constraint]) -> (Option<usize>, Option<usize>) {
    let mut lo = None;
    let mut hi = None;
    for c in constraints {
        match c {
            Constraint::SizeExact(n) => {
                lo = Some(*n);
                hi = Some(*n);
            }
            Constraint::SizeRange { min, max } => {
                lo = lo.or(*min);
                hi = hi.or(*max);
            }
            _ => {}
        }
    }
    (lo, hi)
}

/// A repeated member's or array's bounds on its count of items.
fn count_bounds(occ: &Occurrence) -> (u64, Option<u64>) {
    cddlc_codegen::repeat_bounds(occ)
}

/// Each type's name in the output, unique in any case: `eid` and the socket
/// `$eid` would otherwise both be `Eid`.
fn unique_names(module: &IrModule, base: impl Fn(&str) -> String) -> HashMap<String, String> {
    let mut used = HashSet::new();
    let mut out = HashMap::new();
    for (name, _) in &module.types {
        let b = base(name);
        let mut n = b.clone();
        let mut i = 2;
        while !used.insert(n.to_lowercase()) {
            n = format!("{b}{i}");
            i += 1;
        }
        out.insert(name.to_string(), n);
    }
    out
}
