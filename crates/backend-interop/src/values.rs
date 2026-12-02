//! Random values as code (dgtlrift/cddlc#281): a value from `cddlc sample
//! --seed` written as an expression that builds it with a language's
//! generated types, so a reference application can encode it before any
//! decoder has touched it (`refapp fill`), and compare what comes back with
//! the value it started from.
//!
//! A value of a choice is its first alternative that the value validates as,
//! as each language's decoder reads it.

use cddlc_codegen::{python_field_ident, to_pascal_case, to_snake_case};
use cddlc_ir::{
    Constraint, EnumVariant, IrModule, LiteralValue, Occurrence, Primitive, StructDef,
    StructEncoding, TypeDef, TypeRef,
};
use cddlc_validate::engine::matches;
use cddlc_validate::Value;

/// A value that can't be written in the language (a form its generated
/// types don't hold), with why.
pub type Result<T> = std::result::Result<T, String>;

/// The record's items, by field: each field's items (one, none for an
/// absent optional, or a repeated member's), as the decoders assign them.
fn record_items<'v>(s: &StructDef, items: &'v [Value]) -> Result<Vec<&'v [Value]>> {
    let n = items.len();
    let mut out = Vec::new();
    let mut at = 0;
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        let fixed = s.fields.len() - 1;
        let reps = n.checked_sub(fixed).ok_or("too few items")?;
        for (i, _) in s.fields.iter().enumerate() {
            let k = if i == ri { reps } else { 1 };
            out.push(&items[at..at + k]);
            at += k;
        }
        return Ok(out);
    }
    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    // The first n - required optional items are there, in order.
    let mut optionals = n.checked_sub(required).ok_or("too few items")?;
    for f in &s.fields {
        let k = if f.occurrence.is_required() {
            1
        } else if optionals > 0 {
            optionals -= 1;
            1
        } else {
            0
        };
        out.push(items.get(at..at + k).ok_or("too few items")?);
        at += k;
    }
    Ok(out)
}

/// The value without the type's own tag.
fn untag<'v>(tag: Option<cddlc_ir::CborTag>, v: &'v Value) -> Result<&'v Value> {
    match (tag, v) {
        (None, v) => Ok(v),
        (Some(t), Value::Tag(n, inner)) if *n == t.0 => Ok(inner),
        (Some(t), _) => Err(format!("expected tag {}", t.0)),
    }
}

/// The variant a value of an enum is: the first it validates as.
fn variant<'e>(
    module: &IrModule,
    variants: &'e [EnumVariant],
    v: &Value,
) -> Result<&'e EnumVariant> {
    variants
        .iter()
        .find(|x| matches(module, &x.ty, &x.constraints, v))
        .ok_or_else(|| "no alternative matches".to_string())
}

// ── Python ────────────────────────────────────────────────────────────────────

/// A Python text literal.
fn py_str(t: &str) -> String {
    let mut s = String::from("\"");
    for c in t.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            ' '..='~' => s.push(c),
            c if (c as u32) <= 0xffff => s.push_str(&format!("\\u{:04x}", c as u32)),
            c => s.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    s.push('"');
    s
}

fn py_float(x: f64) -> String {
    if x.is_nan() {
        "float(\"nan\")".into()
    } else if x.is_infinite() {
        if x > 0.0 {
            "float(\"inf\")"
        } else {
            "float(\"-inf\")"
        }
        .into()
    } else {
        format!("{x:?}")
    }
}

/// A value as cbor2 decodes it: what an `any` member holds.
fn py_raw(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Undefined => "cbor2.undefined".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Uint(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(x) | Value::SizedFloat(x, _) => py_float(*x),
        Value::Simple(n) => format!("cbor2.CBORSimpleValue({n})"),
        Value::Text(t) => py_str(t),
        Value::Bytes(b) => format!("bytes.fromhex({:?})", hex(b)),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(py_raw).collect::<Vec<_>>().join(", ")
        ),
        Value::Map(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(k, v)| format!("{}: {}", py_raw(k), py_raw(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Tag(t, inner) => format!("cbor2.CBORTag({t}, {})", py_raw(inner)),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A Python expression building `v` as a value of `ty`.
pub fn python(module: &IrModule, ty: &TypeRef, v: &Value) -> Result<String> {
    match ty {
        TypeRef::Primitive(p) => py_primitive(p, v),
        TypeRef::Named(n) => py_named(module, n, v),
        TypeRef::Tagged(t, inner) => match v {
            Value::Tag(n, x) if *n == t.0 => python(module, inner, x),
            _ => Err(format!("expected tag {}", t.0)),
        },
        TypeRef::Choice(alts) => {
            let a = alts
                .iter()
                .find(|a| matches(module, a, &[], v))
                .ok_or("no alternative matches")?;
            python(module, a, v)
        }
    }
}

fn py_primitive(p: &Primitive, v: &Value) -> Result<String> {
    Ok(match (p, v) {
        (Primitive::Any, v) => py_raw(v),
        (Primitive::Null | Primitive::Undefined, _) => "None".into(),
        (Primitive::Bool, Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        (Primitive::Uint | Primitive::Int, Value::Uint(n)) => n.to_string(),
        (Primitive::Int, Value::Int(n)) => n.to_string(),
        (_, Value::Float(x) | Value::SizedFloat(x, _)) => py_float(*x),
        (
            Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float,
            Value::Uint(n),
        ) => {
            format!("{n}.0")
        }
        (Primitive::Tstr, Value::Text(t)) => py_str(t),
        (Primitive::Bstr, Value::Bytes(b)) => format!("bytes.fromhex({:?})", hex(b)),
        (p, v) => return Err(format!("a {p:?} can't hold {v:?}")),
    })
}

fn py_named(module: &IrModule, name: &str, v: &Value) -> Result<String> {
    let def = module
        .get(name)
        .ok_or_else(|| format!("no type '{name}'"))?;
    let cls = format!("lib.{}", to_pascal_case(name));
    let v = untag(def.tag(), v)?;
    Ok(match def {
        TypeDef::Struct(s) if s.encoding == StructEncoding::Map => {
            let Value::Map(entries) = v else {
                return Err("expected a map".into());
            };
            let mut args = Vec::new();
            let mut used = vec![false; entries.len()];
            for f in &s.fields {
                let key = field_key(&f.key);
                let Some(i) = entries.iter().position(|(k, _)| *k == key) else {
                    continue;
                };
                used[i] = true;
                let fname = python_field_ident(&f.name);
                // An optional nil member is a flag (dgtlrift/cddlc#266).
                let e = if matches!(f.occurrence, Occurrence::Optional)
                    && matches!(f.ty, TypeRef::Primitive(Primitive::Null))
                {
                    "True".into()
                } else {
                    python(module, &f.ty, &entries[i].1)?
                };
                args.push(format!("{fname}={e}"));
            }
            if let Some(r) = &s.rest {
                let rest: Vec<String> = entries
                    .iter()
                    .zip(&used)
                    .filter(|(_, u)| !**u)
                    .map(|((k, x), _)| {
                        Ok(format!(
                            "{}: {}",
                            python(module, &r.key_ty, k)?,
                            python(module, &r.val_ty, x)?
                        ))
                    })
                    .collect::<Result<_>>()?;
                args.push(format!(
                    "{}={{{}}}",
                    python_field_ident(&r.name),
                    rest.join(", ")
                ));
            } else if used.iter().any(|u| !u) {
                return Err("a member the type doesn't have".into());
            }
            format!("{cls}({})", args.join(", "))
        }
        TypeDef::Struct(s) => {
            let Value::Array(items) = v else {
                return Err("expected an array".into());
            };
            let mut args = Vec::new();
            for (f, xs) in s.fields.iter().zip(record_items(s, items)?) {
                let fname = python_field_ident(&f.name);
                if f.occurrence.is_repeated() {
                    let list: Vec<String> = xs
                        .iter()
                        .map(|x| python(module, &f.ty, x))
                        .collect::<Result<_>>()?;
                    args.push(format!("{fname}=[{}]", list.join(", ")));
                } else if let Some(x) = xs.first() {
                    let e = if matches!(f.occurrence, Occurrence::Optional)
                        && matches!(f.ty, TypeRef::Primitive(Primitive::Null))
                    {
                        "True".into()
                    } else {
                        python(module, &f.ty, x)?
                    };
                    args.push(format!("{fname}={e}"));
                }
            }
            format!("{cls}({})", args.join(", "))
        }
        TypeDef::Enum(e) => {
            let x = variant(module, &e.variants, v)?;
            let vname = to_pascal_case(&x.name);
            let unit = matches!(
                x.ty,
                TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
            ) || x.constraints.iter().any(|c| {
                matches!(
                    c,
                    Constraint::Eq(
                        LiteralValue::Text(_) | LiteralValue::Uint(_) | LiteralValue::Int(_)
                    )
                )
            });
            match &x.ty {
                _ if unit => format!("{cls}.make_{vname}()"),
                TypeRef::Primitive(_) | TypeRef::Named(_) => {
                    format!("{cls}.make_{vname}({})", python(module, &x.ty, v)?)
                }
                _ => return Err("a tagged or inline-choice alternative Python can't hold".into()),
            }
        }
        TypeDef::Array(a) => {
            let Value::Array(items) = v else {
                return Err("expected an array".into());
            };
            let list: Vec<String> = match (&a.element, a.flat) {
                // A repeated group: each group's members, inline.
                (TypeRef::Named(n), true) => {
                    let width = match module.get(n) {
                        Some(TypeDef::Struct(s)) => s.fields.len(),
                        _ => 1,
                    };
                    items
                        .chunks(width)
                        .map(|g| python(module, &a.element, &Value::Array(g.to_vec())))
                        .collect::<Result<_>>()?
                }
                _ => items
                    .iter()
                    .map(|x| python(module, &a.element, x))
                    .collect::<Result<_>>()?,
            };
            format!("{cls}(items=[{}])", list.join(", "))
        }
        TypeDef::Map(m) => {
            let Value::Map(entries) = v else {
                return Err("expected a map".into());
            };
            let list: Vec<String> = entries
                .iter()
                .map(|(k, x)| {
                    Ok(format!(
                        "{}: {}",
                        python(module, &m.key_ty, k)?,
                        python(module, &m.val_ty, x)?
                    ))
                })
                .collect::<Result<_>>()?;
            format!("{cls}(entries={{{}}})", list.join(", "))
        }
        TypeDef::Alias(a) => format!("{cls}(value={})", python(module, &a.ty, v)?),
    })
}

fn field_key(k: &cddlc_ir::FieldKey) -> Value {
    match k {
        cddlc_ir::FieldKey::Text(t) => Value::Text(t.to_string()),
        cddlc_ir::FieldKey::Int(n) if *n >= 0 => Value::Uint(*n as u64),
        cddlc_ir::FieldKey::Int(n) => Value::Int(*n),
        cddlc_ir::FieldKey::Uint(n) => Value::Uint(*n),
    }
}

/// A Python module of random values: `VALUES[cddl_type] = [(seed, make), ...]`,
/// each `make` building one value with the generated classes. A value the
/// classes can't hold is a comment, with why.
pub fn python_module(
    module: &IrModule,
    values: &[(String, u64, Value)],
    header: &[String],
) -> String {
    let mut out = String::new();
    for l in header {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str("\"\"\"Random values of each type, built with the generated classes (dgtlrift/cddlc#281).\"\"\"\n\n");
    out.push_str("import cbor2\n\n");
    out.push_str(&format!(
        "import {} as lib\n\n",
        to_snake_case(&module.name)
    ));
    out.push_str("VALUES = {}\n");
    let mut last = String::new();
    for (kind, seed, v) in values {
        if *kind != last {
            out.push_str(&format!("VALUES[{}] = []\n", py_str(kind)));
            last = kind.clone();
        }
        match python(module, &TypeRef::Named(kind.as_str().into()), v) {
            Ok(e) => out.push_str(&format!(
                "VALUES[{}].append(({seed}, lambda: {e}))\n",
                py_str(kind)
            )),
            Err(why) => out.push_str(&format!("# seed {seed}: can't be written: {why}\n")),
        }
    }
    out
}

// ── C# ────────────────────────────────────────────────────────────────────────

/// What C# needs to name the generated types: the namespace, and the
/// backend's renames of rules named like a generated member.
pub struct CsNames {
    ns: String,
    renames: std::collections::HashMap<smol_str::SmolStr, smol_str::SmolStr>,
}

impl CsNames {
    pub fn new(module: &IrModule) -> Self {
        CsNames {
            ns: to_pascal_case(&module.name),
            renames: cddlc_codegen::csharp_reserved_renames(module),
        }
    }

    fn class(&self, name: &str) -> String {
        let n = self.renames.get(name).map(|s| s.as_str()).unwrap_or(name);
        format!("global::{}.{}", self.ns, to_pascal_case(n))
    }
}

/// A C# text literal.
fn cs_str(t: &str) -> String {
    let mut s = String::from("\"");
    for c in t.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            ' '..='~' => s.push(c),
            c if (c as u32) <= 0xffff => s.push_str(&format!("\\u{:04x}", c as u32)),
            c => s.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    s.push('"');
    s
}

fn cs_float(x: f64, single: bool) -> String {
    let (t, suffix) = if single {
        ("float", "f")
    } else {
        ("double", "")
    };
    if x.is_nan() {
        format!("{t}.NaN")
    } else if x.is_infinite() {
        format!(
            "{t}.{}",
            if x > 0.0 {
                "PositiveInfinity"
            } else {
                "NegativeInfinity"
            }
        )
    } else {
        format!("{x:?}{suffix}")
    }
}

fn cs_long(n: i64) -> String {
    if n == i64::MIN {
        "long.MinValue".into()
    } else {
        format!("{n}L")
    }
}

fn cs_bytes(b: &[u8]) -> String {
    format!("Convert.FromHexString(\"{}\")", hex(b))
}

/// A C# expression building `v` as a value of `ty`.
pub fn csharp(module: &IrModule, names: &CsNames, ty: &TypeRef, v: &Value) -> Result<String> {
    match ty {
        TypeRef::Primitive(p) => cs_primitive(p, v),
        TypeRef::Named(n) => cs_named(module, names, n, v),
        TypeRef::Tagged(t, inner) => match v {
            Value::Tag(n, x) if *n == t.0 => csharp(module, names, inner, x),
            _ => Err(format!("expected tag {}", t.0)),
        },
        // An `object` holding the alternative, as the decoder reads it.
        TypeRef::Choice(alts) => {
            let a = alts
                .iter()
                .find(|a| matches(module, a, &[], v))
                .ok_or("no alternative matches")?;
            csharp(module, names, a, v)
        }
    }
}

fn cs_primitive(p: &Primitive, v: &Value) -> Result<String> {
    Ok(match (p, v) {
        // The item's CBOR encoding.
        (Primitive::Any, v) => cs_bytes(&cddlc_validate::sample::to_cbor(v)),
        (Primitive::Null | Primitive::Undefined, _) => "null".into(),
        (Primitive::Bool, Value::Bool(b)) => b.to_string(),
        (Primitive::Uint, Value::Uint(n)) => format!("{n}UL"),
        (Primitive::Int, Value::Uint(n)) => cs_long(*n as i64),
        (Primitive::Int, Value::Int(n)) => cs_long(*n),
        (Primitive::Float16 | Primitive::Float32, Value::Float(x) | Value::SizedFloat(x, _)) => {
            cs_float(*x, true)
        }
        (Primitive::Float64 | Primitive::Float, Value::Float(x) | Value::SizedFloat(x, _)) => {
            cs_float(*x, false)
        }
        (Primitive::Tstr, Value::Text(t)) => cs_str(t),
        (Primitive::Bstr, Value::Bytes(b)) => cs_bytes(b),
        (p, v) => return Err(format!("a {p:?} can't hold {v:?}")),
    })
}

fn cs_named(module: &IrModule, names: &CsNames, name: &str, v: &Value) -> Result<String> {
    let def = module
        .get(name)
        .ok_or_else(|| format!("no type '{name}'"))?;
    let cls = names.class(name);
    let v = untag(def.tag(), v)?;
    let field = |f: &cddlc_ir::FieldDef, x: &Value| -> Result<String> {
        // An optional nil member is a DBNull when there (dgtlrift/cddlc#266).
        if matches!(f.occurrence, Occurrence::Optional)
            && matches!(f.ty, TypeRef::Primitive(Primitive::Null))
        {
            return Ok("DBNull.Value".into());
        }
        csharp(module, names, &f.ty, x)
    };
    Ok(match def {
        TypeDef::Struct(s) if s.encoding == StructEncoding::Map => {
            let Value::Map(entries) = v else {
                return Err("expected a map".into());
            };
            let mut sets = Vec::new();
            let mut used = vec![false; entries.len()];
            for f in &s.fields {
                let key = field_key(&f.key);
                let Some(i) = entries.iter().position(|(k, _)| *k == key) else {
                    continue;
                };
                used[i] = true;
                sets.push(format!(
                    "{} = {}",
                    to_pascal_case(&f.name),
                    field(f, &entries[i].1)?
                ));
            }
            if let Some(r) = &s.rest {
                let rest: Vec<String> = entries
                    .iter()
                    .zip(&used)
                    .filter(|(_, u)| !**u)
                    .map(|((k, x), _)| {
                        Ok(format!(
                            "[{}] = {}",
                            csharp(module, names, &r.key_ty, k)?,
                            csharp(module, names, &r.val_ty, x)?
                        ))
                    })
                    .collect::<Result<_>>()?;
                sets.push(format!(
                    "{} = {{ {} }}",
                    to_pascal_case(&r.name),
                    rest.join(", ")
                ));
            } else if used.iter().any(|u| !u) {
                return Err("a member the type doesn't have".into());
            }
            format!("new {cls} {{ {} }}", sets.join(", "))
        }
        TypeDef::Struct(s) => {
            let Value::Array(items) = v else {
                return Err("expected an array".into());
            };
            let mut sets = Vec::new();
            for (f, xs) in s.fields.iter().zip(record_items(s, items)?) {
                let p = to_pascal_case(&f.name);
                if f.occurrence.is_repeated() {
                    let list: Vec<String> = xs
                        .iter()
                        .map(|x| csharp(module, names, &f.ty, x))
                        .collect::<Result<_>>()?;
                    sets.push(format!("{p} = {{ {} }}", list.join(", ")));
                } else if let Some(x) = xs.first() {
                    sets.push(format!("{p} = {}", field(f, x)?));
                }
            }
            format!("new {cls} {{ {} }}", sets.join(", "))
        }
        TypeDef::Enum(e) => {
            let x = variant(module, &e.variants, v)?;
            let vname = format!("{cls}.{}", cddlc_codegen::csharp_variant_name(&x.name));
            let unit = matches!(x.ty, TypeRef::Primitive(Primitive::Null))
                || x.constraints.iter().any(
                    |c| matches!(c, Constraint::Eq(l) if !matches!(l, LiteralValue::Bytes(_))),
                );
            if unit {
                format!("{vname}.Instance")
            } else {
                format!("new {vname}({})", csharp(module, names, &x.ty, v)?)
            }
        }
        TypeDef::Array(a) => {
            let Value::Array(items) = v else {
                return Err("expected an array".into());
            };
            let list: Vec<String> = match (&a.element, a.flat) {
                (TypeRef::Named(n), true) => {
                    let width = match module.get(n) {
                        Some(TypeDef::Struct(s)) => s.fields.len(),
                        _ => 1,
                    };
                    items
                        .chunks(width)
                        .map(|g| csharp(module, names, &a.element, &Value::Array(g.to_vec())))
                        .collect::<Result<_>>()?
                }
                _ => items
                    .iter()
                    .map(|x| csharp(module, names, &a.element, x))
                    .collect::<Result<_>>()?,
            };
            format!("new {cls} {{ Items = {{ {} }} }}", list.join(", "))
        }
        TypeDef::Map(m) => {
            let Value::Map(entries) = v else {
                return Err("expected a map".into());
            };
            let list: Vec<String> = entries
                .iter()
                .map(|(k, x)| {
                    Ok(format!(
                        "[{}] = {}",
                        csharp(module, names, &m.key_ty, k)?,
                        csharp(module, names, &m.val_ty, x)?
                    ))
                })
                .collect::<Result<_>>()?;
            format!("new {cls} {{ Entries = {{ {} }} }}", list.join(", "))
        }
        // A constrained or tagged alias takes its value in its constructor;
        // a plain one has a settable Value.
        TypeDef::Alias(a) if a.constraints.is_empty() && a.tagged.is_none() => {
            format!(
                "new {cls} {{ Value = {} }}",
                csharp(module, names, &a.ty, v)?
            )
        }
        TypeDef::Alias(a) => format!("new {cls}({})", csharp(module, names, &a.ty, v)?),
    })
}

/// A C# file of random values for the reference app's `fill`:
/// `RefAppValues.All`, each (CDDL type, seed, a function building the value).
/// A value the classes can't hold is a comment, with why.
pub fn csharp_file(
    module: &IrModule,
    values: &[(String, u64, Value)],
    header: &[String],
) -> String {
    let names = CsNames::new(module);
    let mut out = String::new();
    for l in header {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str(
        "// Random values of each type, built with the generated classes (dgtlrift/cddlc#281).\n",
    );
    out.push_str("static class RefAppValues\n{\n");
    out.push_str("    public static readonly List<(string Type, ulong Seed, Func<object> Make)> All = new()\n    {\n");
    for (kind, seed, v) in values {
        match csharp(module, &names, &TypeRef::Named(kind.as_str().into()), v) {
            Ok(e) => out.push_str(&format!(
                "        ({}, {seed}UL, () => {e}),\n",
                cs_str(kind)
            )),
            Err(why) => out.push_str(&format!(
                "        // seed {seed}: can't be written: {why}\n"
            )),
        }
    }
    out.push_str("    };\n}\n");
    out
}
