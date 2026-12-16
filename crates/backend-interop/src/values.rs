//! Random values as code (dgtlrift/cddlc#281): a value from `cddlc sample
//! --seed` written as an expression that builds it with a language's
//! generated types, so a reference application can encode it before any
//! decoder has touched it (`refapp fill`), and compare what comes back with
//! the value it started from.
//!
//! A value of a choice is its first alternative that the value validates as,
//! as each language's decoder reads it.

use cddlc_codegen::{python_field_ident, to_pascal_case};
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
fn record_items<'v>(
    module: &IrModule,
    s: &StructDef,
    items: &'v [Value],
) -> Result<Vec<&'v [Value]>> {
    let n = items.len();
    let mut out = Vec::new();
    let mut at = 0;
    // Matched by type, as the decoders do (dgtlrift/cddlc#134).
    if cddlc_codegen::record_backtracks(s) {
        let counts = cddlc_ir::match_record(
            &cddlc_codegen::record_member_bounds(s),
            n as u64,
            &mut |m, i| {
                let f = &s.fields[m];
                matches(module, &f.ty, &f.constraints, &items[i as usize])
            },
        )
        .map_err(|_| "the items don't match the record's members".to_string())?;
        for k in counts {
            let k = k as usize;
            out.push(&items[at..at + k]);
            at += k;
        }
        return Ok(out);
    }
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
            for (f, xs) in s.fields.iter().zip(record_items(module, s, items)?) {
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
        backend_python::py_module_name(&module.name)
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
            for (f, xs) in s.fields.iter().zip(record_items(module, s, items)?) {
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

// ── C++ ───────────────────────────────────────────────────────────────────────

/// What C++ needs to build a value: the types in a cycle (a choice with one of
/// them keeps its first alternative, and a member that leads back to its
/// owner is a `Box`), the backend's type renames, and fixed capacities.
pub struct CppCtx<'m> {
    module: &'m IrModule,
    renames: std::collections::HashMap<smol_str::SmolStr, smol_str::SmolStr>,
    recursive: std::collections::HashSet<String>,
    max_array: usize,
    tmp: std::cell::Cell<usize>,
}

impl<'m> CppCtx<'m> {
    pub fn new(module: &'m IrModule, max_array: usize) -> Self {
        let mut recursive = std::collections::HashSet::new();
        for (name, def) in &module.types {
            let children: Vec<&TypeRef> = match def {
                TypeDef::Struct(s) => s
                    .fields
                    .iter()
                    .map(|f| &f.ty)
                    .chain(s.rest.iter().map(|r| &r.val_ty))
                    .collect(),
                TypeDef::Enum(e) => e.variants.iter().map(|v| &v.ty).collect(),
                TypeDef::Array(a) => vec![&a.element],
                TypeDef::Map(m) => vec![&m.key_ty, &m.val_ty],
                TypeDef::Alias(a) => vec![&a.ty],
            };
            if children
                .iter()
                .any(|t| cddlc_codegen::is_indirect(name, t, module))
            {
                recursive.insert(name.to_string());
            }
        }
        CppCtx {
            module,
            renames: cddlc_codegen::cpp_reserved_renames(module),
            recursive,
            max_array,
            tmp: std::cell::Cell::new(0),
        }
    }

    fn class(&self, name: &str) -> String {
        to_pascal_case(self.renames.get(name).map(|s| s.as_str()).unwrap_or(name))
    }

    fn temp(&self) -> String {
        self.tmp.set(self.tmp.get() + 1);
        format!("_t{}", self.tmp.get())
    }

    fn primitive_type(p: &Primitive) -> &'static str {
        match p {
            Primitive::Bool => "bool",
            Primitive::Null | Primitive::Undefined => "std::monostate",
            Primitive::Uint => "uint64_t",
            Primitive::Int => "int64_t",
            Primitive::Float16 | Primitive::Float32 => "float",
            Primitive::Float64 | Primitive::Float => "double",
            Primitive::Tstr | Primitive::Bstr | Primitive::Any => "std::string_view",
        }
    }

    /// A choice held as a `std::variant` (C++'s rule, dgtlrift/cddlc#279): its
    /// alternatives and their C++ types; `None` when it keeps its first.
    fn variant<'a>(&self, alts: &'a [TypeRef]) -> Option<Vec<(&'a TypeRef, String)>> {
        let mut out: Vec<(&TypeRef, String)> = Vec::new();
        for a in alts {
            let t = match a {
                TypeRef::Primitive(Primitive::Any) => return None,
                TypeRef::Primitive(p) => Self::primitive_type(p).to_owned(),
                TypeRef::Named(n) if !self.recursive.contains(n.as_str()) => self.class(n),
                _ => return None,
            };
            if out.iter().any(|(_, u)| *u == t) {
                return None;
            }
            out.push((a, t));
        }
        (out.len() > 1).then_some(out)
    }

    fn type_of(&self, ty: &TypeRef) -> String {
        match ty {
            TypeRef::Primitive(p) => Self::primitive_type(p).to_owned(),
            TypeRef::Named(n) => self.class(n),
            TypeRef::Tagged(_, inner) => self.type_of(inner),
            TypeRef::Choice(alts) => match self.variant(alts) {
                Some(v) => format!(
                    "std::variant<{}>",
                    v.iter()
                        .map(|(_, t)| t.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                None => alts
                    .first()
                    .map(|a| self.type_of(a))
                    .unwrap_or_else(|| "std::monostate".into()),
            },
        }
    }

    /// Whether `owner`'s member of type `ty` is held in a `Box`: it leads back
    /// to `owner` (the backend's rule, dgtlrift/cddlc#156).
    fn boxed(&self, owner: &str, ty: &TypeRef) -> Option<String> {
        let named = match ty {
            TypeRef::Named(n) => Some(n.as_str()),
            TypeRef::Choice(alts) if self.variant(alts).is_none() => match alts.first() {
                Some(TypeRef::Named(n)) => Some(n.as_str()),
                _ => None,
            },
            _ => None,
        }?;
        cddlc_codegen::is_indirect(owner, ty, self.module).then(|| self.class(named))
    }
}

/// Text or bytes as a `std::string_view` literal: each byte octal-escaped, so
/// NUL bytes stay and no escape runs into the next character.
fn cpp_view(b: &[u8]) -> String {
    let body: String = b.iter().map(|x| format!("\\{x:03o}")).collect();
    format!("std::string_view(\"{body}\", {})", b.len())
}

fn cpp_float(x: f64, single: bool) -> String {
    let t = if single { "float" } else { "double" };
    if x.is_nan() {
        format!("std::numeric_limits<{t}>::quiet_NaN()")
    } else if x.is_infinite() {
        format!(
            "{}std::numeric_limits<{t}>::infinity()",
            if x < 0.0 { "-" } else { "" }
        )
    } else {
        format!("{x:?}{}", if single { "f" } else { "" })
    }
}

fn cpp_literal(p: &Primitive, v: &Value) -> Result<String> {
    Ok(match (p, v) {
        (Primitive::Any, v) => cpp_view(&cddlc_validate::sample::to_cbor(v)),
        (Primitive::Null | Primitive::Undefined, _) => "std::monostate{}".into(),
        (Primitive::Bool, Value::Bool(b)) => b.to_string(),
        (Primitive::Uint, Value::Uint(n)) => format!("UINT64_C({n})"),
        (Primitive::Int, Value::Uint(n)) => format!("INT64_C({n})"),
        (Primitive::Int, Value::Int(n)) if *n == i64::MIN => "INT64_MIN".into(),
        (Primitive::Int, Value::Int(n)) => format!("INT64_C({n})"),
        (Primitive::Float16 | Primitive::Float32, Value::Float(x) | Value::SizedFloat(x, _)) => {
            cpp_float(*x, true)
        }
        (Primitive::Float64 | Primitive::Float, Value::Float(x) | Value::SizedFloat(x, _)) => {
            cpp_float(*x, false)
        }
        (Primitive::Tstr, Value::Text(t)) => cpp_view(t.as_bytes()),
        (Primitive::Bstr, Value::Bytes(b)) => cpp_view(b),
        (p, v) => return Err(format!("a {p:?} can't hold {v:?}")),
    })
}

impl CppCtx<'_> {
    /// Statements setting `target` (an lvalue of `ty`'s C++ type) to `v`.
    pub fn build(&self, out: &mut String, target: &str, ty: &TypeRef, v: &Value) -> Result<()> {
        match ty {
            TypeRef::Primitive(p) => out.push_str(&format!("{target} = {};\n", cpp_literal(p, v)?)),
            TypeRef::Tagged(t, inner) => match v {
                Value::Tag(n, x) if *n == t.0 => self.build(out, target, inner, x)?,
                _ => return Err(format!("expected tag {}", t.0)),
            },
            TypeRef::Choice(alts) => {
                let a = alts
                    .iter()
                    .find(|a| matches(self.module, a, &[], v))
                    .ok_or("no alternative matches")?;
                match self.variant(alts) {
                    Some(_) => match a {
                        TypeRef::Primitive(p) => out.push_str(&format!(
                            "{target} = static_cast<{}>({});\n",
                            Self::primitive_type(p),
                            cpp_literal(p, v)?
                        )),
                        _ => {
                            let t = self.temp();
                            out.push_str(&format!("{{ {} {t}{{}};\n", self.type_of(a)));
                            self.build(out, &t, a, v)?;
                            out.push_str(&format!("{target} = std::move({t}); }}\n"));
                        }
                    },
                    // Held as its first alternative.
                    None if std::ptr::eq(a, &alts[0]) => self.build(out, target, a, v)?,
                    None => return Err("an alternative C++ holds only the first of".into()),
                }
            }
            TypeRef::Named(n) => self.named(out, target, n, v)?,
        }
        Ok(())
    }

    /// A member: `Box`ed when it leads back to its owner, an optional's value
    /// emplaced, an optional nil a monostate.
    fn member(
        &self,
        out: &mut String,
        owner: &str,
        target: &str,
        f: &cddlc_ir::FieldDef,
        x: &Value,
    ) -> Result<()> {
        let optional = matches!(f.occurrence, Occurrence::Optional);
        if let Some(inner) = self.boxed(owner, &f.ty) {
            // `x / null`, boxed: null is the empty Box.
            if let TypeRef::Choice(alts) = &f.ty {
                if !matches(self.module, &alts[0], &[], x) {
                    return match x {
                        Value::Null => Ok(()),
                        _ => Err("an alternative C++ holds only the first of".into()),
                    };
                }
            }
            let t = self.temp();
            out.push_str(&format!("{{ {inner} {t}{{}};\n"));
            let ty = match &f.ty {
                TypeRef::Choice(alts) => &alts[0],
                ty => ty,
            };
            self.build(out, &t, ty, x)?;
            out.push_str(&format!("{target} = Box<{inner}>(std::move({t})); }}\n"));
        } else if optional && matches!(f.ty, TypeRef::Primitive(Primitive::Null)) {
            out.push_str(&format!("{target} = std::monostate{{}};\n"));
        } else if optional {
            out.push_str(&format!("{target}.emplace();\n"));
            self.build(out, &format!("(*{target})"), &f.ty, x)?;
        } else {
            self.build(out, target, &f.ty, x)?;
        }
        Ok(())
    }

    fn cap(&self, occ: &Occurrence) -> usize {
        cddlc_codegen::capacity_value(
            occ.capacity().unwrap_or(&cddlc_ir::Capacity::Dynamic),
            self.max_array,
        )
    }

    fn named(&self, out: &mut String, target: &str, name: &str, v: &Value) -> Result<()> {
        let def = self
            .module
            .get(name)
            .ok_or_else(|| format!("no type '{name}'"))?;
        let cls = self.class(name);
        let v = untag(def.tag(), v)?;
        match def {
            TypeDef::Struct(s) if s.encoding == StructEncoding::Map => {
                let Value::Map(entries) = v else {
                    return Err("expected a map".into());
                };
                let mut used = vec![false; entries.len()];
                for f in &s.fields {
                    let key = field_key(&f.key);
                    let Some(i) = entries.iter().position(|(k, _)| *k == key) else {
                        continue;
                    };
                    used[i] = true;
                    let field = format!("{target}.{}", cddlc_codegen::cpp_ident(&f.name));
                    self.member(out, name, &field, f, &entries[i].1)?;
                }
                let rest: Vec<&(Value, Value)> = entries
                    .iter()
                    .zip(&used)
                    .filter(|(_, u)| !**u)
                    .map(|(e, _)| e)
                    .collect();
                match &s.rest {
                    Some(r) => {
                        let rn = format!("{target}.{}", cddlc_codegen::cpp_ident(&r.name));
                        if rest.len() > self.cap(&r.occurrence) {
                            return Err("more other entries than its capacity".into());
                        }
                        for (i, (k, x)) in rest.iter().enumerate() {
                            self.build(out, &format!("{rn}[{i}].first"), &r.key_ty, k)?;
                            self.build(out, &format!("{rn}[{i}].second"), &r.val_ty, x)?;
                        }
                        out.push_str(&format!("{rn}_count = {};\n", rest.len()));
                    }
                    None if !rest.is_empty() => return Err("a member the type doesn't have".into()),
                    None => {}
                }
            }
            TypeDef::Struct(s) => {
                let Value::Array(items) = v else {
                    return Err("expected an array".into());
                };
                for (f, xs) in s.fields.iter().zip(record_items(self.module, s, items)?) {
                    let field = format!("{target}.{}", cddlc_codegen::cpp_ident(&f.name));
                    if f.occurrence.is_repeated() {
                        if xs.len() > self.cap(&f.occurrence) {
                            return Err("more items than its capacity".into());
                        }
                        for (i, x) in xs.iter().enumerate() {
                            self.build(out, &format!("{field}[{i}]"), &f.ty, x)?;
                        }
                        out.push_str(&format!("{field}_count = {};\n", xs.len()));
                    } else if let Some(x) = xs.first() {
                        self.member(out, name, &field, f, x)?;
                    }
                }
            }
            TypeDef::Enum(e) => {
                let x = variant(self.module, &e.variants, v)?;
                let vname = to_pascal_case(&x.name);
                let unit = matches!(
                    x.ty,
                    TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
                ) || x.constraints.iter().any(
                    |c| matches!(c, Constraint::Eq(l) if !matches!(l, LiteralValue::Bytes(_))),
                );
                match &x.ty {
                    _ if unit => out.push_str(&format!("{target} = {cls}::make_{vname}();\n")),
                    TypeRef::Primitive(p) => out.push_str(&format!(
                        "{target} = {cls}::make_{vname}({});\n",
                        cpp_literal(p, v)?
                    )),
                    TypeRef::Named(n) => {
                        let inner = self.class(n);
                        let t = self.temp();
                        out.push_str(&format!("{{ {inner} {t}{{}};\n"));
                        self.named(out, &t, n, v)?;
                        if cddlc_codegen::is_indirect(name, &x.ty, self.module) {
                            out.push_str(&format!("{target} = {cls}::make_{vname}(Box<{inner}>(std::move({t}))); }}\n"));
                        } else {
                            out.push_str(&format!(
                                "{target} = {cls}::make_{vname}(std::move({t})); }}\n"
                            ));
                        }
                    }
                    _ => return Err("a tagged or inline-choice alternative".into()),
                }
            }
            TypeDef::Array(a) => {
                let Value::Array(items) = v else {
                    return Err("expected an array".into());
                };
                let groups: Vec<Value> = match (&a.element, a.flat) {
                    (TypeRef::Named(n), true) => {
                        let width = match self.module.get(n) {
                            Some(TypeDef::Struct(s)) => s.fields.len(),
                            _ => 1,
                        };
                        items
                            .chunks(width)
                            .map(|g| Value::Array(g.to_vec()))
                            .collect()
                    }
                    _ => items.clone(),
                };
                if groups.len() > self.cap(&a.occurrence) {
                    return Err("more items than its capacity".into());
                }
                for (i, x) in groups.iter().enumerate() {
                    self.build(out, &format!("{target}.items[{i}]"), &a.element, x)?;
                }
                out.push_str(&format!("{target}.count = {};\n", groups.len()));
            }
            TypeDef::Map(m) => {
                let Value::Map(entries) = v else {
                    return Err("expected a map".into());
                };
                if entries.len() > self.cap(&m.occurrence) {
                    return Err("more entries than its capacity".into());
                }
                for (i, (k, x)) in entries.iter().enumerate() {
                    self.build(out, &format!("{target}.entries[{i}].first"), &m.key_ty, k)?;
                    self.build(out, &format!("{target}.entries[{i}].second"), &m.val_ty, x)?;
                }
                out.push_str(&format!("{target}.count = {};\n", entries.len()));
            }
            TypeDef::Alias(a) => self.build(out, &format!("{target}.value"), &a.ty, v)?,
        }
        Ok(())
    }
}

/// A C++ header of random values for the reference app's `fill`: `RF_VALUES`,
/// each a function that builds one value with the generated types and hands
/// it to the app's `fill_one`. A value the types can't hold is a comment,
/// with why.
pub fn cpp_header(
    module: &IrModule,
    values: &[(String, u64, Value)],
    header: &[String],
    max_array: usize,
) -> String {
    let ctx = CppCtx::new(module, max_array);
    let mut out = String::new();
    for l in header {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str(
        "// Random values of each type, built with the generated types (dgtlrift/cddlc#281).\n",
    );
    out.push_str("static const std::vector<std::string (*)()> RF_VALUES = {\n");
    for (kind, seed, v) in values {
        let mut body = String::new();
        match ctx.named(&mut body, "v", kind, v) {
            Ok(()) => out.push_str(&format!(
                "    [] {{\n        {} v{{}};\n{}        return fill_one(v, {:?}, UINT64_C({seed}));\n    }},\n",
                ctx.class(kind),
                body.lines().map(|l| format!("        {l}\n")).collect::<String>(),
                kind
            )),
            Err(why) => out.push_str(&format!("    // {kind}, seed {seed}: can't be written: {why}\n")),
        }
    }
    out.push_str("};\n");
    out
}

// ── PHP ───────────────────────────────────────────────────────────────────────

/// What PHP needs to name the generated types: the namespace and each type's
/// class (dgtlrift/cddlc#172).
pub struct PhpNames {
    ns: String,
    classes: std::collections::HashMap<String, String>,
}

impl PhpNames {
    pub fn new(module: &IrModule, namespace: Option<&str>) -> Self {
        PhpNames {
            ns: backend_php::php_namespace(&module.name, namespace),
            classes: backend_php::class_names(module),
        }
    }

    fn class(&self, name: &str) -> Result<String> {
        let c = self
            .classes
            .get(name)
            .ok_or_else(|| format!("no type '{name}'"))?;
        Ok(format!("\\{}\\{c}", self.ns))
    }
}

/// An item as the runtime holds it: an `any` value, or an inline choice's
/// value that isn't a plain PHP scalar.
fn php_item(v: &Value) -> Result<String> {
    use backend_php::{php_bytes, php_float, php_int, php_str};
    Ok(match v {
        Value::Null => "new Rt\\Item('null')".into(),
        Value::Undefined => "new Rt\\Item('null', null, 64, null, 0, true)".into(),
        Value::Bool(b) => format!("new Rt\\Item('bool', {b})"),
        Value::Uint(n) => format!("new Rt\\Item('uint', {})", php_int(*n as i128)),
        Value::Int(n) => format!(
            "new Rt\\Item('{}', {})",
            if *n < 0 { "nint" } else { "uint" },
            php_int(*n as i128)
        ),
        Value::Float(x) => format!("new Rt\\Item('float', {})", php_float(*x)),
        Value::SizedFloat(x, w) => format!("new Rt\\Item('float', {}, {w})", php_float(*x)),
        Value::Simple(n) => {
            return Err(format!(
                "simple value {n}: the PHP runtime has no item for it"
            ))
        }
        Value::Text(t) => format!("new Rt\\Item('text', {})", php_str(t)),
        Value::Bytes(b) => format!("new Rt\\Item('bytes', {})", php_bytes(b)),
        Value::Array(items) => format!(
            "new Rt\\Item('array', [{}])",
            items
                .iter()
                .map(php_item)
                .collect::<Result<Vec<_>>>()?
                .join(", ")
        ),
        Value::Map(entries) => format!(
            "new Rt\\Item('map', [{}])",
            entries
                .iter()
                .map(|(k, x)| Ok(format!("[{}, {}]", php_item(k)?, php_item(x)?)))
                .collect::<Result<Vec<_>>>()?
                .join(", ")
        ),
        Value::Tag(t, inner) => format!(
            "new Rt\\Item('tag', {}, 64, null, {})",
            php_item(inner)?,
            php_int(*t as i128)
        ),
    })
}

/// A PHP expression building `v` as a value of `ty`.
pub fn php(module: &IrModule, names: &PhpNames, ty: &TypeRef, v: &Value) -> Result<String> {
    match ty {
        TypeRef::Primitive(p) => php_primitive(p, v),
        TypeRef::Named(n) => php_named(module, names, n, v),
        TypeRef::Tagged(t, inner) => match v {
            Value::Tag(n, x) if *n == t.0 => php(module, names, inner, x),
            _ => Err(format!("expected tag {}", t.0)),
        },
        // One type or null: Nil::Null for null.
        TypeRef::Choice(alts)
            if alts.len() == 2
                && alts
                    .iter()
                    .filter(|a| matches!(a, TypeRef::Primitive(Primitive::Null)))
                    .count()
                    == 1 =>
        {
            match v {
                Value::Null => Ok("Rt\\Nil::Null".into()),
                _ => {
                    let a = alts
                        .iter()
                        .find(|a| !matches!(a, TypeRef::Primitive(Primitive::Null)))
                        .expect("the other alternative");
                    php(module, names, a, v)
                }
            }
        }
        // Any other inline choice holds what the runtime reads: a scalar, or
        // an item (a uint above PHP_INT_MAX stays one).
        TypeRef::Choice(_) => match v {
            Value::Uint(n) if *n <= i64::MAX as u64 => Ok(n.to_string()),
            Value::Int(n) => Ok(backend_php::php_int(*n as i128)),
            Value::Float(x) | Value::SizedFloat(x, _) => Ok(backend_php::php_float(*x)),
            Value::Bool(b) => Ok(b.to_string()),
            Value::Text(t) => Ok(backend_php::php_str(t)),
            Value::Null => Ok("Rt\\Nil::Null".into()),
            other => php_item(other),
        },
    }
}

fn php_primitive(p: &Primitive, v: &Value) -> Result<String> {
    use backend_php::{php_bytes, php_float, php_int, php_str};
    Ok(match (p, v) {
        (Primitive::Any, v) => php_item(v)?,
        (Primitive::Null | Primitive::Undefined, _) => "Rt\\Nil::Null".into(),
        (Primitive::Bool, Value::Bool(b)) => b.to_string(),
        (Primitive::Uint | Primitive::Int, Value::Uint(n)) => php_int(*n as i128),
        (Primitive::Int, Value::Int(n)) => php_int(*n as i128),
        (_, Value::Float(x) | Value::SizedFloat(x, _)) => php_float(*x),
        (
            Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float,
            Value::Uint(n),
        ) => php_float(*n as f64),
        (
            Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float,
            Value::Int(n),
        ) => php_float(*n as f64),
        (Primitive::Tstr, Value::Text(t)) => php_str(t),
        (Primitive::Bstr, Value::Bytes(b)) => php_bytes(b),
        (p, v) => return Err(format!("a {p:?} can't hold {v:?}")),
    })
}

fn php_named(module: &IrModule, names: &PhpNames, name: &str, v: &Value) -> Result<String> {
    let def = module
        .get(name)
        .ok_or_else(|| format!("no type '{name}'"))?;
    let cls = names.class(name)?;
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
                let e = if f.occurrence.is_repeated() {
                    let Value::Array(items) = &entries[i].1 else {
                        return Err(format!("{}: expected an array", f.name));
                    };
                    format!(
                        "[{}]",
                        items
                            .iter()
                            .map(|x| php(module, names, &f.ty, x))
                            .collect::<Result<Vec<_>>>()?
                            .join(", ")
                    )
                } else {
                    php(module, names, &f.ty, &entries[i].1)?
                };
                args.push(format!("{}: {e}", backend_php::php_prop(&f.name)));
            }
            if let Some(r) = &s.rest {
                // Keys of their own type are [key, value] pairs (dgtlrift/cddlc#181).
                let pairs = !cddlc_codegen::rest_keys_are_text(r, module);
                let rest: Vec<String> = entries
                    .iter()
                    .zip(&used)
                    .filter(|(_, u)| !**u)
                    .map(|((k, x), _)| {
                        let v = php(module, names, &r.val_ty, x)?;
                        if pairs {
                            return Ok(format!("[{}, {v}]", php(module, names, &r.key_ty, k)?));
                        }
                        let Value::Text(k) = k else {
                            return Err("an other entry's key that isn't text".to_string());
                        };
                        Ok(format!("{} => {v}", backend_php::php_str(k)))
                    })
                    .collect::<Result<_>>()?;
                args.push(format!(
                    "{}: [{}]",
                    backend_php::php_prop(&r.name),
                    rest.join(", ")
                ));
            } else if used.iter().any(|u| !u) {
                return Err("a member the type doesn't have".into());
            }
            format!("new {cls}({})", args.join(", "))
        }
        TypeDef::Struct(s) => {
            let Value::Array(items) = v else {
                return Err("expected an array".into());
            };
            let mut args = Vec::new();
            for (f, xs) in s.fields.iter().zip(record_items(module, s, items)?) {
                let prop = backend_php::php_prop(&f.name);
                if f.occurrence.is_repeated() {
                    let list: Vec<String> = xs
                        .iter()
                        .map(|x| php(module, names, &f.ty, x))
                        .collect::<Result<_>>()?;
                    args.push(format!("{prop}: [{}]", list.join(", ")));
                } else if let Some(x) = xs.first() {
                    args.push(format!("{prop}: {}", php(module, names, &f.ty, x)?));
                }
            }
            format!("new {cls}({})", args.join(", "))
        }
        TypeDef::Enum(e) => {
            let x = variant(module, &e.variants, v)?;
            if backend_php::is_backed_enum(e) {
                format!("{cls}::{}", backend_php::php_case(&x.name))
            } else {
                let method = backend_php::php_variant_method(&x.name);
                match &x.ty {
                    _ if !backend_php::has_payload(x) => match &x.ty {
                        TypeRef::Tagged(..) | TypeRef::Choice(_) => {
                            return Err(
                                "a tagged or inline-choice alternative PHP can't hold".into()
                            )
                        }
                        _ => format!("{cls}::{method}()"),
                    },
                    TypeRef::Primitive(_) | TypeRef::Named(_) => {
                        format!("{cls}::{method}({})", php(module, names, &x.ty, v)?)
                    }
                    _ => return Err("a tagged or inline-choice alternative PHP can't hold".into()),
                }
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
                        .map(|g| php(module, names, &a.element, &Value::Array(g.to_vec())))
                        .collect::<Result<_>>()?
                }
                _ => items
                    .iter()
                    .map(|x| php(module, names, &a.element, x))
                    .collect::<Result<_>>()?,
            };
            format!("new {cls}([{}])", list.join(", "))
        }
        TypeDef::Map(m) => {
            let Value::Map(entries) = v else {
                return Err("expected a map".into());
            };
            let pairs = backend_php::table_is_pairs(module, m);
            let list: Vec<String> = entries
                .iter()
                .map(|(k, x)| {
                    let k = php(module, names, &m.key_ty, k)?;
                    let x = php(module, names, &m.val_ty, x)?;
                    Ok(if pairs {
                        format!("[{k}, {x}]")
                    } else {
                        format!("{k} => {x}")
                    })
                })
                .collect::<Result<_>>()?;
            format!("new {cls}([{}])", list.join(", "))
        }
        TypeDef::Alias(a) => php(module, names, &a.ty, v)?,
    })
}

/// A PHP file of random values, returning `[cddl_type => [[seed, make], ...]]`,
/// each `make` building one value with the generated classes. A value the
/// classes can't hold is a comment, with why.
pub fn php_file(
    module: &IrModule,
    namespace: Option<&str>,
    values: &[(String, u64, Value)],
    header: &[String],
) -> String {
    let names = PhpNames::new(module, namespace);
    let mut out = String::from("<?php\n\n");
    for l in header {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str(
        "// Random values of each type, built with the generated classes (dgtlrift/cddlc#281).\n\n",
    );
    out.push_str("declare(strict_types=1);\n\n");
    out.push_str(&format!("use {}\\Runtime as Rt;\n\n", names.ns));
    out.push_str("return [\n");
    let mut last: Option<&str> = None;
    for (kind, seed, v) in values {
        if last != Some(kind.as_str()) {
            if last.is_some() {
                out.push_str("    ],\n");
            }
            out.push_str(&format!("    {} => [\n", backend_php::php_str(kind)));
            last = Some(kind.as_str());
        }
        match php(module, &names, &TypeRef::Named(kind.as_str().into()), v) {
            Ok(e) => out.push_str(&format!("        [{seed}, static fn () => {e}],\n")),
            Err(why) => out.push_str(&format!(
                "        // seed {seed}: can't be written: {}\n",
                why.replace('\n', " ")
            )),
        }
    }
    if last.is_some() {
        out.push_str("    ],\n");
    }
    out.push_str("];\n");
    out
}
