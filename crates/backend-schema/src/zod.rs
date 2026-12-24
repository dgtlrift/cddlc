//! Zod output (dgtlrift/cddlc#117): a TypeScript package with a Zod schema and
//! an inferred type for each type, validating the JSON form of a value
//! (`Type.parse(JSON.parse(text))`), as google/cddlconv's `--format zod` does.
//!
//! ```text
//! <module>-zod/
//!   package.json, tsconfig.json, .prettierignore
//!   src/<module>.ts          ← export const SensorReading = z.object({...}).strict()
//!   tests/samples.test.ts    ← sample values from cddlc parse; node --test
//! ```

use cddlc_codegen::{
    to_pascal_case, Backend, CodegenError, CodegenOptions, CodegenOutput, GeneratedFile,
    IndentWriter,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldDef, IrModule, LiteralValue, MapDef,
    Occurrence, Primitive, StructDef, StructEncoding, TypeDef, TypeRef,
};

use crate::json::quote;
use crate::{base64url_len, count_bounds, is_float, or_null, size_bounds};

pub struct ZodBackend;

impl Backend for ZodBackend {
    fn language_name(&self) -> &str {
        "Zod"
    }
    fn file_extension(&self) -> &str {
        "ts"
    }

    fn generate(
        &self,
        module: &IrModule,
        opts: &CodegenOptions,
    ) -> Result<CodegenOutput, CodegenError> {
        // A type whose name would be another's, whatever its case, is
        // `<name>-2` (dgtlrift/cddlc#437).
        let unclashed = cddlc_codegen::unclash_type_names(module);
        let module = &unclashed;
        let json_opts = CodegenOptions {
            format: cddlc_codegen::Format::Json,
            ..opts.clone()
        };
        cddlc_codegen::check_rest_keys(module, &json_opts, "Zod", false)?;
        let name = module.name.as_str();
        let dir = format!("{name}-zod");
        let file = file_name(name);
        let cx = Cx::new(module);
        Ok(CodegenOutput {
            files: vec![
                GeneratedFile {
                    path: format!("{dir}/package.json"),
                    content: package_json(&dir, opts),
                },
                GeneratedFile {
                    path: format!("{dir}/tsconfig.json"),
                    content: TSCONFIG.to_owned(),
                },
                GeneratedFile {
                    path: format!("{dir}/src/{file}.ts"),
                    content: emit_module(&cx, opts),
                },
                GeneratedFile {
                    path: format!("{dir}/tests/samples.test.ts"),
                    content: emit_tests(&cx, &file, opts),
                },
                // Generated code: prettier, run in the package, leaves it as is.
                GeneratedFile {
                    path: format!("{dir}/.prettierignore"),
                    content: cddlc_codegen::PRETTIER_IGNORE.to_owned(),
                },
            ],
        })
    }
}

/// The module's file name: its name, a valid identifier-ish file name.
fn file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

struct Cx<'a> {
    module: &'a IrModule,
    names: std::collections::HashMap<String, String>,
    recursive: std::collections::HashSet<String>,
}

/// TypeScript's reserved words, which can't name a `const`.
const TS_RESERVED: &[&str] = &[
    "Break",
    "Case",
    "Catch",
    "Class",
    "Const",
    "Continue",
    "Debugger",
    "Default",
    "Delete",
    "Do",
    "Else",
    "Enum",
    "Export",
    "Extends",
    "False",
    "Finally",
    "For",
    "Function",
    "If",
    "Import",
    "In",
    "Instanceof",
    "New",
    "Null",
    "Return",
    "Super",
    "Switch",
    "This",
    "Throw",
    "True",
    "Try",
    "Typeof",
    "Var",
    "Void",
    "While",
    "With",
];

impl<'a> Cx<'a> {
    fn new(module: &'a IrModule) -> Self {
        Cx {
            module,
            names: crate::unique_names(module, |n| {
                let mut s = to_pascal_case(n);
                if s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit()) {
                    s.insert(0, 'T');
                }
                if TS_RESERVED.contains(&s.as_str()) || s == "z" {
                    s.push('_');
                }
                s
            }),
            recursive: crate::recursive_types(module),
        }
    }

    /// A type's `const` name.
    fn name(&self, cddl: &str) -> String {
        self.names
            .get(cddl)
            .cloned()
            .unwrap_or_else(|| to_pascal_case(cddl))
    }
}

fn package_json(dir: &str, opts: &CodegenOptions) -> String {
    let header: Vec<String> =
        cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash)
            .into_iter()
            .map(|l| format!("    {}", quote(l.trim_start_matches("//").trim_start())))
            .collect();
    format!(
        r#"{{
  "//": [
{header}
  ],
  "name": "{name}",
  "version": "0.1.0",
  "description": "Zod schemas, @generated by cddlc",
  "type": "module",
  "main": "./dist/src/index.js",
  "scripts": {{
    "build": "tsc",
    "test": "node --test dist/tests/samples.test.js"
  }},
  "dependencies": {{
    "zod": "^3.23.8"
  }},
  "devDependencies": {{
    "@types/node": "^20.0.0",
    "typescript": "^5.4.0"
  }}
}}
"#,
        header = header.join(",\n"),
        name = dir.to_lowercase(),
    )
}

const TSCONFIG: &str = r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "NodeNext",
    "moduleResolution": "NodeNext",
    "strict": true,
    "outDir": "dist",
    "rootDir": ".",
    "declaration": true,
    "skipLibCheck": true
  },
  "include": ["src", "tests"]
}
"#;

fn emit_module(cx: &Cx, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(2);
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Zod schemas of the schema's JSON form: Type.parse(JSON.parse(text)).");
    w.blank();
    w.line("import { z } from \"zod\";");
    for (name, def) in &cx.module.types {
        w.blank();
        let (doc, deprecated) = match def {
            TypeDef::Struct(s) => (s.doc.as_deref(), s.deprecated),
            TypeDef::Enum(e) => (e.doc.as_deref(), e.deprecated),
            TypeDef::Array(a) => (a.doc.as_deref(), a.deprecated),
            TypeDef::Map(m) => (m.doc.as_deref(), m.deprecated),
            TypeDef::Alias(a) => (a.doc.as_deref(), a.deprecated),
        };
        jsdoc(&mut w, doc, deprecated);
        let n = cx.name(name);
        let body = def_schema(cx, def);
        if cx.recursive.contains(name.as_str()) {
            // A type that contains itself: its schema is lazy, and its type
            // can't be inferred.
            w.line(&format!(
                "export const {n}: z.ZodTypeAny = z.lazy(() => {body});"
            ));
            w.line(&format!("export type {n} = unknown;"));
        } else {
            w.line(&format!("export const {n} = {body};"));
            w.line(&format!("export type {n} = z.infer<typeof {n}>;"));
        }
    }
    w.finish()
}

fn jsdoc(w: &mut IndentWriter, doc: Option<&str>, deprecated: bool) {
    let lines: Vec<&str> = doc.map(|d| d.lines().collect()).unwrap_or_default();
    if lines.is_empty() && !deprecated {
        return;
    }
    w.line("/**");
    for l in lines {
        w.line(format!(" * {}", l.replace("*/", "* /")).trim_end());
    }
    if deprecated {
        w.line(" * @deprecated");
    }
    w.line(" */");
}

fn def_schema(cx: &Cx, def: &TypeDef) -> String {
    match def {
        TypeDef::Struct(s) if s.encoding == StructEncoding::Map => map_schema(cx, s),
        TypeDef::Struct(s) => record_schema(cx, s),
        TypeDef::Enum(e) => enum_schema(cx, e),
        TypeDef::Array(a) => array_schema(cx, a),
        TypeDef::Map(m) => table_schema(cx, m),
        TypeDef::Alias(a) => alias_schema(cx, a),
    }
}

/// A value of `ty`. A named type is lazy, so the order of definitions
/// doesn't matter.
fn type_schema(cx: &Cx, ty: &TypeRef) -> String {
    match ty {
        TypeRef::Primitive(p) => primitive_schema(p),
        TypeRef::Named(n) => format!("z.lazy(() => {})", cx.name(n)),
        TypeRef::Tagged(_, inner) => type_schema(cx, inner),
        TypeRef::Choice(cs) => match or_null(cs) {
            Some(a) => format!("{}.nullable()", type_schema(cx, a)),
            None => union(cs.iter().map(|c| type_schema(cx, c)).collect()),
        },
    }
}

fn union(items: Vec<String>) -> String {
    match items.len() {
        0 => "z.never()".into(),
        1 => items.into_iter().next().unwrap(),
        _ => format!("z.union([{}])", items.join(", ")),
    }
}

fn primitive_schema(p: &Primitive) -> String {
    match p {
        Primitive::Uint => "z.number().int().nonnegative()".into(),
        Primitive::Int => "z.number().int()".into(),
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
            "z.number()".into()
        }
        Primitive::Bool => "z.boolean()".into(),
        Primitive::Tstr => "z.string()".into(),
        // A byte string is base64url text without padding.
        Primitive::Bstr => "z.string().regex(/^[A-Za-z0-9_-]*$/)".into(),
        Primitive::Null | Primitive::Undefined => "z.null()".into(),
        Primitive::Any => "z.unknown()".into(),
    }
}

/// A TypeScript literal of a CDDL literal, as its JSON form.
fn ts_literal(v: &LiteralValue) -> String {
    match v {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Null => "null".into(),
        LiteralValue::Uint(n) => n.to_string(),
        LiteralValue::Int(n) => n.to_string(),
        LiteralValue::Float(f) => crate::float_text(*f),
        LiteralValue::Bytes(b) => quote(&crate::base64url(b)),
        LiteralValue::Text(t) => quote(t),
    }
}

/// A JavaScript regular expression literal for a `.regexp`, matching the
/// whole text.
fn regex_literal(pattern: &str) -> String {
    format!("new RegExp({})", quote(&format!("^(?:{pattern})$")))
}

/// A value of `ty`, with its constraints.
fn constrained(cx: &Cx, ty: &TypeRef, constraints: &[Constraint]) -> String {
    // A literal pins the value.
    if let Some(l) = constraints.iter().find_map(|c| match c {
        Constraint::Eq(l) => Some(l),
        _ => None,
    }) {
        return format!("z.literal({})", ts_literal(l));
    }
    let mut s = type_schema(cx, ty);
    let p = crate::base_primitive(ty);
    let (lo, hi) = size_bounds(constraints);
    match p {
        // Zod counts UTF-16 units; CDDL's .size counts UTF-8 bytes, the same
        // for ASCII text.
        Some(Primitive::Tstr) => {
            if let Some(lo) = lo {
                s.push_str(&format!(".min({lo})"));
            }
            if let Some(hi) = hi {
                s.push_str(&format!(".max({hi})"));
            }
        }
        Some(Primitive::Bstr) => {
            if let Some(lo) = lo {
                s.push_str(&format!(".min({})", base64url_len(lo)));
            }
            if let Some(hi) = hi {
                s.push_str(&format!(".max({})", base64url_len(hi)));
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
                    s.push_str(&format!(".gte({lo})"));
                }
                if let Some(hi) = max {
                    s.push_str(&format!(".{}({hi})", if *inclusive { "lte" } else { "lt" }));
                }
            }
            Constraint::ValueRangeUint {
                min,
                max,
                inclusive,
            } if numeric => {
                if let Some(lo) = min {
                    s.push_str(&format!(".gte({lo})"));
                }
                if let Some(hi) = max {
                    s.push_str(&format!(".{}({hi})", if *inclusive { "lte" } else { "lt" }));
                }
            }
            Constraint::ValueRangeF64 {
                min,
                max,
                min_inclusive,
                max_inclusive,
            } if numeric => {
                if let Some(lo) = min {
                    s.push_str(&format!(
                        ".{}({})",
                        if *min_inclusive { "gte" } else { "gt" },
                        crate::float_text(*lo)
                    ));
                }
                if let Some(hi) = max {
                    s.push_str(&format!(
                        ".{}({})",
                        if *max_inclusive { "lte" } else { "lt" },
                        crate::float_text(*hi)
                    ));
                }
            }
            Constraint::Ne(v) => {
                s.push_str(&format!(".refine((x) => x !== {})", ts_literal(v)));
            }
            Constraint::Regexp { pattern, .. } if matches!(p, Some(Primitive::Tstr)) => {
                s.push_str(&format!(".regex({})", regex_literal(pattern)));
            }
            _ => {}
        }
    }
    s
}

fn member_schema(cx: &Cx, f: &FieldDef) -> String {
    constrained(cx, &f.ty, &f.constraints)
}

/// A map: `z.object({...})`, with no other members (`.strict()`), or other
/// entries of one type (`.catchall(...)`).
fn map_schema(cx: &Cx, s: &StructDef) -> String {
    let mut members = Vec::new();
    for f in &s.fields {
        let key = quote(&cddlc_codegen::field_key_json(&f.key));
        let mut v = if f.occurrence.is_repeated() {
            let (min, max) = count_bounds(&f.occurrence);
            let mut a = format!("z.array({})", member_schema(cx, f));
            if min > 0 {
                a.push_str(&format!(".min({min})"));
            }
            if let Some(max) = max {
                a.push_str(&format!(".max({max})"));
            }
            a
        } else {
            member_schema(cx, f)
        };
        if matches!(f.occurrence, Occurrence::Optional) {
            v.push_str(".optional()");
        }
        members.push(format!("{key}: {v}"));
    }
    let obj = format!("z.object({{ {} }})", members.join(", "));
    match &s.rest {
        // Several members with computed keys: a value of any of theirs
        // (dgtlrift/cddlc#136).
        Some(_) if !s.more_rests.is_empty() => format!(
            "{obj}.catchall({})",
            union(
                s.rest
                    .iter()
                    .chain(&s.more_rests)
                    .map(|r| type_schema(cx, &r.val_ty))
                    .collect()
            )
        ),
        Some(r) => format!("{obj}.catchall({})", type_schema(cx, &r.val_ty)),
        None => format!("{obj}.strict()"),
    }
}

/// A record: a tuple of its members' values. Optional members at the end are
/// a tuple of each length; other shapes are checked by length only.
fn record_schema(cx: &Cx, s: &StructDef) -> String {
    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    let total = s.fields.len();
    // Matched by type (dgtlrift/cddlc#134): checked by length only.
    if cddlc_codegen::record_backtracks(s) {
        let bounds = cddlc_codegen::record_member_bounds(s);
        let mut t = format!(
            "z.array(z.unknown()).min({})",
            bounds.iter().map(|b| b.0).sum::<u64>()
        );
        if let Some(max) = bounds.iter().map(|b| b.1).sum::<Option<u64>>() {
            t.push_str(&format!(".max({max})"));
        }
        return t;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        let rf = &s.fields[ri];
        if ri + 1 == total {
            let (min, max) = count_bounds(&rf.occurrence);
            let fixed: Vec<String> = s.fields[..ri]
                .iter()
                .map(|f| member_schema(cx, f))
                .collect();
            let mut t = format!(
                "z.tuple([{}]).rest({})",
                fixed.join(", "),
                member_schema(cx, rf)
            );
            let lo = ri as u64 + min;
            t.push_str(&format!(".refine((a) => a.length >= {lo}"));
            if let Some(max) = max {
                t.push_str(&format!(" && a.length <= {}", ri as u64 + max));
            }
            t.push(')');
            return t;
        }
        return format!(
            "z.array(z.unknown()).min({})",
            total as u64 - 1 + count_bounds(&rf.occurrence).0
        );
    }
    if cddlc_codegen::record_optionals_before(s).is_some() {
        return format!("z.array(z.unknown()).min({required}).max({total})");
    }
    let items: Vec<String> = s.fields.iter().map(|f| member_schema(cx, f)).collect();
    if required == total {
        return format!("z.tuple([{}])", items.join(", "));
    }
    let tuples: Vec<String> = (required..=total)
        .map(|n| format!("z.tuple([{}])", items[..n].join(", ")))
        .collect();
    union(tuples)
}

fn variant_schema(cx: &Cx, v: &EnumVariant) -> String {
    match &v.ty {
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined) => "z.null()".into(),
        ty => constrained(cx, ty, &v.constraints),
    }
}

/// A choice: `z.enum` of text literals, else a union.
fn enum_schema(cx: &Cx, e: &EnumDef) -> String {
    let texts: Vec<&str> = e
        .variants
        .iter()
        .filter_map(|v| {
            v.constraints.iter().find_map(|c| match c {
                Constraint::Eq(LiteralValue::Text(t)) => Some(t.as_str()),
                _ => None,
            })
        })
        .collect();
    if !texts.is_empty() && texts.len() == e.variants.len() {
        return format!(
            "z.enum([{}])",
            texts
                .iter()
                .map(|t| quote(t))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    union(e.variants.iter().map(|v| variant_schema(cx, v)).collect())
}

fn array_schema(cx: &Cx, a: &ArrayDef) -> String {
    let (min, max) = count_bounds(&a.occurrence);
    let width = match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => match cx.module.get(n) {
            Some(TypeDef::Struct(r)) => Some(r.fields.len() as u64),
            _ => None,
        },
        _ => None,
    };
    let (mut s, k) = match width {
        // A repeated group: each group's members inline; checked by length.
        Some(w) => (
            format!("z.array(z.unknown()).refine((a) => a.length % {w} === 0)"),
            w,
        ),
        None => (format!("z.array({})", type_schema(cx, &a.element)), 1),
    };
    if width.is_none() {
        if min > 0 {
            s.push_str(&format!(".min({})", min * k));
        }
        if let Some(max) = max {
            s.push_str(&format!(".max({})", max * k));
        }
    }
    s
}

/// A table: `z.record`, its keys as text (an integer key is its digits).
fn table_schema(cx: &Cx, m: &MapDef) -> String {
    let key = match crate::base_primitive(&m.key_ty) {
        Some(Primitive::Uint) => "z.string().regex(/^(0|[1-9][0-9]*)$/)".to_owned(),
        Some(Primitive::Int) => "z.string().regex(/^(0|-?[1-9][0-9]*)$/)".to_owned(),
        _ => "z.string()".to_owned(),
    };
    let mut s = format!("z.record({key}, {})", type_schema(cx, &m.val_ty));
    let (min, max) = count_bounds(&m.occurrence);
    if min > 0 || max.is_some() {
        let mut checks = Vec::new();
        if min > 0 {
            checks.push(format!("Object.keys(o).length >= {min}"));
        }
        if let Some(max) = max {
            checks.push(format!("Object.keys(o).length <= {max}"));
        }
        s.push_str(&format!(".refine((o) => {})", checks.join(" && ")));
    }
    s
}

fn alias_schema(cx: &Cx, a: &AliasDef) -> String {
    constrained(cx, &a.ty, &a.constraints)
}

/// A test per type: sample values from `cddlc sample` (their JSON form)
/// parse.
fn emit_tests(cx: &Cx, file: &str, opts: &CodegenOptions) -> String {
    use cddlc_validate::sample::{sample, to_json_text, SampleOptions};
    let mut w = IndentWriter::new(2);
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Sample values of each type, from cddlc sample: each parses. npm test");
    w.blank();
    w.line("import { test } from \"node:test\";");
    w.line("import assert from \"node:assert/strict\";");
    w.line(&format!("import * as S from \"../src/{file}.js\";"));
    w.blank();
    for (name, def) in &cx.module.types {
        let mut values = Vec::new();
        for seed in [None, Some(1u64), Some(2), Some(3), Some(4), Some(5)] {
            let Ok(v) = sample(
                cx.module,
                Some(name),
                SampleOptions {
                    minimal: false,
                    seed,
                },
            ) else {
                continue;
            };
            // JSON has no NaN or infinity.
            if has_non_finite(&v) {
                continue;
            }
            // Only values that validate (a `.regexp` isn't always met).
            if cddlc_validate::validate_from(
                cx.module,
                Some(name),
                &v,
                cddlc_validate::Source::Cbor,
            )
            .is_err()
            {
                continue;
            }
            let text = to_json_text(&v);
            if !values.contains(&text) {
                values.push(text);
            }
        }
        if values.is_empty() {
            continue;
        }
        let n = cx.name(name);
        w.line(&format!(
            "test({}, () => {{",
            quote(&format!("{n} parses its samples"))
        ));
        w.indent();
        for v in &values {
            w.line(&format!("S.{n}.parse(JSON.parse({}));", quote(v)));
        }
        // A map, record, array or table isn't text.
        if matches!(
            def,
            TypeDef::Struct(_) | TypeDef::Array(_) | TypeDef::Map(_)
        ) {
            w.line(&format!(
                "assert.throws(() => S.{n}.parse(\"not a {}\"));",
                name.replace('"', "")
            ));
        }
        w.dedent();
        w.line("});");
        w.blank();
    }
    format!("{}\n", w.finish().trim_end())
}

/// Whether a value has a float JSON can't hold (NaN, infinity).
fn has_non_finite(v: &cddlc_validate::Value) -> bool {
    use cddlc_validate::Value;
    match v {
        Value::Float(x) | Value::SizedFloat(x, _) => !x.is_finite(),
        Value::Array(items) => items.iter().any(has_non_finite),
        Value::Map(entries) => entries
            .iter()
            .any(|(k, x)| has_non_finite(k) || has_non_finite(x)),
        Value::Tag(_, inner) => has_non_finite(inner),
        _ => false,
    }
}
