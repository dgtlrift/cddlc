//! JSON Schema (draft 2020-12) output (dgtlrift/cddlc#117): one file,
//! `<module>.schema.json`, with a `$defs` entry per type, named as in the
//! CDDL, and the root type as the schema itself.
//!
//! Some CDDL has no JSON Schema form: a record with an optional member
//! before a required one, a repeated group in an array, `.bits`, `.cbor`,
//! and a text encoding. Those are described as closely as JSON Schema can,
//! with a `$comment` saying what isn't checked.

use cddlc_codegen::{Backend, CodegenError, CodegenOptions, CodegenOutput, GeneratedFile};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldDef, IrModule, LiteralValue, MapDef,
    Occurrence, Primitive, StructDef, StructEncoding, TypeDef, TypeRef,
};

use crate::json::J;
use crate::{base64url_len, count_bounds, is_float, literal_json, or_null, size_bounds};

pub struct JsonSchemaBackend;

impl Backend for JsonSchemaBackend {
    fn language_name(&self) -> &str {
        "JSON Schema"
    }
    fn file_extension(&self) -> &str {
        "json"
    }

    fn generate(
        &self,
        module: &IrModule,
        opts: &CodegenOptions,
    ) -> Result<CodegenOutput, CodegenError> {
        // JSON objects have text keys (dgtlrift/cddlc#136).
        let json_opts = CodegenOptions {
            format: cddlc_codegen::Format::Json,
            ..opts.clone()
        };
        cddlc_codegen::check_rest_keys(module, &json_opts, "JSON Schema", false)?;
        let name = module.name.as_str();
        Ok(CodegenOutput {
            files: vec![GeneratedFile {
                path: format!("{name}.schema.json"),
                content: schema_document(module, opts).pretty(),
            }],
        })
    }
}

/// The whole document: `$schema`, the root type, and `$defs`.
pub fn schema_document(module: &IrModule, opts: &CodegenOptions) -> J {
    let header: Vec<String> =
        cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash)
            .into_iter()
            .map(|l| l.trim_start_matches("//").trim_start().to_owned())
            .collect();
    let mut defs = J::obj();
    for (name, def) in &module.types {
        defs.set(name, def_schema(module, def));
    }
    J::obj()
        .with(
            "$schema",
            J::str("https://json-schema.org/draft/2020-12/schema"),
        )
        .with("$comment", J::str(header.join("\n")))
        .with("title", J::str(module.name.as_str()))
        .with("$ref", J::str(format!("#/$defs/{}", module.root)))
        .with("$defs", defs)
}

fn def_ref(name: &str) -> J {
    J::obj().with("$ref", J::str(format!("#/$defs/{name}")))
}

fn documented(mut s: J, doc: Option<&str>, deprecated: bool) -> J {
    if let Some(d) = doc.filter(|d| !d.trim().is_empty()) {
        s.set("description", J::str(d.trim()));
    }
    if deprecated {
        s.set("deprecated", J::Bool(true));
    }
    s
}

fn def_schema(module: &IrModule, def: &TypeDef) -> J {
    match def {
        TypeDef::Struct(s) if s.encoding == StructEncoding::Map => {
            documented(map_schema(module, s), s.doc.as_deref(), s.deprecated)
        }
        TypeDef::Struct(s) => documented(record_schema(module, s), s.doc.as_deref(), s.deprecated),
        TypeDef::Enum(e) => documented(enum_schema(module, e), e.doc.as_deref(), e.deprecated),
        TypeDef::Array(a) => documented(array_schema(module, a), a.doc.as_deref(), a.deprecated),
        TypeDef::Map(m) => documented(table_schema(module, m), m.doc.as_deref(), m.deprecated),
        TypeDef::Alias(a) => documented(alias_schema(a), a.doc.as_deref(), a.deprecated),
    }
}

/// A value of `ty`.
fn type_schema(ty: &TypeRef) -> J {
    match ty {
        TypeRef::Primitive(p) => primitive_schema(p),
        TypeRef::Named(n) => def_ref(n),
        // JSON has no tags.
        TypeRef::Tagged(_, inner) => type_schema(inner),
        TypeRef::Choice(cs) => match or_null(cs) {
            Some(a) => J::obj().with(
                "anyOf",
                J::Arr(vec![type_schema(a), J::obj().with("type", J::str("null"))]),
            ),
            None => J::obj().with("anyOf", J::Arr(cs.iter().map(type_schema).collect())),
        },
    }
}

fn primitive_schema(p: &Primitive) -> J {
    let t = |s: &str| J::obj().with("type", J::str(s));
    match p {
        Primitive::Uint => t("integer").with("minimum", J::num(0)),
        Primitive::Int => t("integer"),
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
            t("number")
        }
        Primitive::Bool => t("boolean"),
        Primitive::Tstr => t("string"),
        // A byte string is base64url text without padding.
        Primitive::Bstr => t("string")
            .with("contentEncoding", J::str("base64url"))
            .with("pattern", J::str("^[A-Za-z0-9_-]*$")),
        Primitive::Null | Primitive::Undefined => t("null"),
        Primitive::Any => J::obj(),
    }
}

/// A value of `ty`, with its constraints. On a named type, they're another
/// schema the value must also meet (`allOf`).
fn constrained(ty: &TypeRef, constraints: &[Constraint]) -> J {
    let base = type_schema(ty);
    let Some(p) = crate::base_primitive(ty) else {
        let extra = constraint_keys(J::obj(), None, constraints);
        return if extra == J::obj() {
            base
        } else {
            J::obj().with("allOf", J::Arr(vec![base, extra]))
        };
    };
    constraint_keys(base, Some(p), constraints)
}

/// Adds the keywords for each constraint on a value of primitive `p`.
fn constraint_keys(mut s: J, p: Option<&Primitive>, constraints: &[Constraint]) -> J {
    let mut unchecked = Vec::new();
    let (lo, hi) = size_bounds(constraints);
    match p {
        // JSON Schema counts characters; CDDL's .size counts UTF-8 bytes, the
        // same for ASCII text.
        Some(Primitive::Tstr) => {
            if let Some(lo) = lo {
                s.set("minLength", J::num(lo));
            }
            if let Some(hi) = hi {
                s.set("maxLength", J::num(hi));
            }
        }
        // A byte string's length as base64url text.
        Some(Primitive::Bstr) => {
            if let Some(lo) = lo {
                s.set("minLength", J::num(base64url_len(lo)));
            }
            if let Some(hi) = hi {
                s.set("maxLength", J::num(base64url_len(hi)));
            }
        }
        _ => {}
    }
    let numeric = p.is_some_and(|p| matches!(p, Primitive::Uint | Primitive::Int) || is_float(p));
    for c in constraints {
        match c {
            Constraint::ValueRangeInt {
                min,
                max,
                inclusive,
            } if numeric => {
                if let Some(lo) = min {
                    s.set("minimum", J::num(lo));
                }
                if let Some(hi) = max {
                    s.set(
                        if *inclusive {
                            "maximum"
                        } else {
                            "exclusiveMaximum"
                        },
                        J::num(hi),
                    );
                }
            }
            Constraint::ValueRangeUint {
                min,
                max,
                inclusive,
            } if numeric => {
                if let Some(lo) = min {
                    s.set("minimum", J::num(lo));
                }
                if let Some(hi) = max {
                    s.set(
                        if *inclusive {
                            "maximum"
                        } else {
                            "exclusiveMaximum"
                        },
                        J::num(hi),
                    );
                }
            }
            Constraint::ValueRangeF64 {
                min,
                max,
                min_inclusive,
                max_inclusive,
            } if numeric => {
                if let Some(lo) = min {
                    s.set(
                        if *min_inclusive {
                            "minimum"
                        } else {
                            "exclusiveMinimum"
                        },
                        J::Num(crate::float_text(*lo)),
                    );
                }
                if let Some(hi) = max {
                    s.set(
                        if *max_inclusive {
                            "maximum"
                        } else {
                            "exclusiveMaximum"
                        },
                        J::Num(crate::float_text(*hi)),
                    );
                }
            }
            Constraint::Eq(v) => {
                s.set("const", literal_json(v));
            }
            Constraint::Ne(v) => {
                s.set("not", J::obj().with("const", literal_json(v)));
            }
            Constraint::Default(v) => {
                s.set("default", literal_json(v));
            }
            // The whole text, in ECMA-262's dialect (close to XSD's for most
            // patterns).
            Constraint::Regexp { pattern, .. } => {
                s.set("pattern", J::str(format!("^(?:{pattern})$")));
            }
            Constraint::SizeExact(_) | Constraint::SizeRange { .. } => {}
            Constraint::Bits(_) => unchecked.push(".bits"),
            Constraint::CborEmbedded(_) => unchecked.push(".cbor"),
            Constraint::CborSeq(_) => unchecked.push(".cborseq"),
            Constraint::TextEncoded { encoding, .. } => unchecked.push(encoding.control()),
            _ => {}
        }
    }
    if !unchecked.is_empty() {
        s.set(
            "$comment",
            J::str(format!("not checked here: {}", unchecked.join(", "))),
        );
    }
    s
}

fn member_schema(f: &FieldDef) -> J {
    let mut s = constrained(&f.ty, &f.constraints);
    if let Some(d) = &f.default {
        s.set("default", literal_json(d));
    }
    documented(s, f.doc.as_deref(), f.deprecated)
}

/// A map: its members by key (an integer key is its decimal text), the
/// required ones, and either no others or its other entries' values.
fn map_schema(_module: &IrModule, s: &StructDef) -> J {
    let mut props = J::obj();
    let mut required = Vec::new();
    for f in &s.fields {
        let key = cddlc_codegen::field_key_json(&f.key);
        let v = if f.occurrence.is_repeated() {
            let (min, max) = count_bounds(&f.occurrence);
            let mut a = J::obj()
                .with("type", J::str("array"))
                .with("items", member_schema(f));
            if min > 0 {
                a.set("minItems", J::num(min));
            }
            if let Some(max) = max {
                a.set("maxItems", J::num(max));
            }
            a
        } else {
            member_schema(f)
        };
        props.set(&key, v);
        let needed = match &f.occurrence {
            Occurrence::Optional => false,
            o if o.is_repeated() => count_bounds(o).0 > 0,
            _ => true,
        };
        if needed {
            required.push(J::str(key));
        }
    }
    let mut out = J::obj()
        .with("type", J::str("object"))
        .with("properties", props);
    if !required.is_empty() {
        out.set("required", J::Arr(required));
    }
    match &s.rest {
        // Several members with computed keys: a value of any of theirs
        // (dgtlrift/cddlc#136).
        Some(_) if !s.more_rests.is_empty() => {
            let vals: Vec<J> = s
                .rest
                .iter()
                .chain(&s.more_rests)
                .map(|r| type_schema(&r.val_ty))
                .collect();
            out.set("additionalProperties", J::obj().with("anyOf", J::Arr(vals)));
        }
        Some(r) => {
            out.set("additionalProperties", type_schema(&r.val_ty));
            // At least one other entry beside the required members.
            if matches!(r.occurrence, Occurrence::OneOrMore { .. }) {
                out.set("minProperties", J::num(required_count(s) + 1));
            }
        }
        None => {
            out.set("additionalProperties", J::Bool(false));
        }
    }
    out
}

fn required_count(s: &StructDef) -> usize {
    s.fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count()
}

/// A record: an array of its members' values, in order.
fn record_schema(_module: &IrModule, s: &StructDef) -> J {
    let required = required_count(s);
    let total = s.fields.len();
    let mut out = J::obj().with("type", J::str("array"));
    // Matched by type (dgtlrift/cddlc#134): which items are which depends on
    // what they are, so only the length is checked.
    if cddlc_codegen::record_backtracks(s) {
        let bounds = cddlc_codegen::record_member_bounds(s);
        out.set("minItems", J::num(bounds.iter().map(|b| b.0).sum::<u64>()));
        if let Some(max) = bounds.iter().map(|b| b.1).sum::<Option<u64>>() {
            out.set("maxItems", J::num(max));
        }
        out.set(
            "$comment",
            J::str("members matched by their types: only the length is checked"),
        );
        return out;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        let rf = &s.fields[ri];
        let (min, max) = count_bounds(&rf.occurrence);
        let fixed = total - 1;
        out.set("minItems", J::num(fixed as u64 + min));
        if let Some(max) = max {
            out.set("maxItems", J::num(fixed as u64 + max));
        }
        // The repeated member last: its items follow the others.
        if ri + 1 == total {
            out.set(
                "prefixItems",
                J::Arr(s.fields[..ri].iter().map(member_schema).collect()),
            );
            out.set("items", member_schema(rf));
        } else {
            out.set(
                "$comment",
                J::str(format!(
                    "the repeated member {} sits between others: only the length is checked",
                    rf.name
                )),
            );
        }
        return out;
    }
    out.set("minItems", J::num(required));
    out.set("maxItems", J::num(total));
    if cddlc_codegen::record_optionals_before(s).is_some() {
        // Which items are which depends on the length.
        out.set(
            "$comment",
            J::str("an optional member before a required one: only the length is checked"),
        );
        return out;
    }
    // `[]` has no items: `prefixItems` may not be empty (RFC 8990's
    // `(locator-option / [])`), and `maxItems: 0` says it all.
    if !s.fields.is_empty() {
        out.set(
            "prefixItems",
            J::Arr(s.fields.iter().map(member_schema).collect()),
        );
    }
    out.set("items", J::Bool(false));
    out
}

/// A variant's value: its literal, null, or its type.
fn variant_schema(v: &EnumVariant) -> J {
    if let Some(l) = v.constraints.iter().find_map(|c| match c {
        Constraint::Eq(l) => Some(l),
        _ => None,
    }) {
        return J::obj().with("const", literal_json(l));
    }
    match &v.ty {
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined) => {
            J::obj().with("type", J::str("null"))
        }
        ty => constrained(ty, &v.constraints),
    }
}

fn literal_of(v: &EnumVariant) -> Option<&LiteralValue> {
    v.constraints.iter().find_map(|c| match c {
        Constraint::Eq(l) => Some(l),
        _ => None,
    })
}

/// A choice: `enum` for literals only, `anyOf` otherwise.
fn enum_schema(_module: &IrModule, e: &EnumDef) -> J {
    let lits: Vec<J> = e
        .variants
        .iter()
        .filter_map(|v| {
            if matches!(
                v.ty,
                TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
            ) {
                Some(J::Null)
            } else {
                literal_of(v).map(literal_json)
            }
        })
        .collect();
    if lits.len() == e.variants.len() {
        return J::obj().with("enum", J::Arr(lits));
    }
    J::obj().with(
        "anyOf",
        J::Arr(e.variants.iter().map(variant_schema).collect()),
    )
}

fn array_schema(module: &IrModule, a: &ArrayDef) -> J {
    let (min, max) = count_bounds(&a.occurrence);
    let mut out = J::obj().with("type", J::str("array"));
    // A repeated group: each group's members inline.
    let width = match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => match module.get(n) {
            Some(TypeDef::Struct(r)) => Some(r.fields.len() as u64),
            _ => None,
        },
        _ => None,
    };
    match width {
        Some(w) => {
            if min > 0 {
                out.set("minItems", J::num(min * w));
            }
            if let Some(max) = max {
                out.set("maxItems", J::num(max * w));
            }
            out.set(
                "$comment",
                J::str(format!(
                    "a repeated group: each group's {w} members inline; their types aren't checked here"
                )),
            );
        }
        None => {
            out.set("items", type_schema(&a.element));
            if min > 0 {
                out.set("minItems", J::num(min));
            }
            if let Some(max) = max {
                out.set("maxItems", J::num(max));
            }
        }
    }
    out
}

/// A table: an object whose values are of one type. An integer key is its
/// decimal text.
fn table_schema(_module: &IrModule, m: &MapDef) -> J {
    let mut out = J::obj()
        .with("type", J::str("object"))
        .with("additionalProperties", type_schema(&m.val_ty));
    match crate::base_primitive(&m.key_ty) {
        Some(Primitive::Uint) => {
            out.set(
                "propertyNames",
                J::obj().with("pattern", J::str("^(0|[1-9][0-9]*)$")),
            );
        }
        Some(Primitive::Int) => {
            out.set(
                "propertyNames",
                J::obj().with("pattern", J::str("^(0|-?[1-9][0-9]*)$")),
            );
        }
        _ => {}
    }
    let (min, max) = count_bounds(&m.occurrence);
    if min > 0 {
        out.set("minProperties", J::num(min));
    }
    if let Some(max) = max {
        out.set("maxProperties", J::num(max));
    }
    out
}

fn alias_schema(a: &AliasDef) -> J {
    constrained(&a.ty, &a.constraints)
}
