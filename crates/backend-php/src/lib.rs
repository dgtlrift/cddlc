//! PHP backend for cddlc: PHP 8.1+ (64-bit), with no runtime dependencies.
//!
//! Emits a Composer package:
//!   <module>-cbor/
//!     composer.json              ← PSR-4 autoload; PHPUnit for the tests
//!     phpunit.xml.dist
//!     src/<Type>.php             ← one class (or enum) per CDDL type
//!     src/Runtime/{Item,Nil,CddlException,R}.php
//!                                ← the item model and a CBOR (or JSON) codec
//!     tests/RoundtripTest.php    ← PHPUnit roundtrip tests
//!
//! Every type `T` has static `T::validate($v)`, `T::toRaw($v)` /
//! `T::fromRaw($item)` (to and from an item model that keeps text and bytes,
//! and integers and floats, apart) and `T::encode($v)` / `T::decode($data)`.
//! A map or record is a final class with a public property per member; a
//! choice of text or of integer literals is a backed enum; any other choice is
//! a final class with `kind` and `value`; an array or table is a final class
//! holding a PHP array; an alias is the plain PHP value.
mod runtime;

use cddlc_codegen::{
    to_pascal_case, Backend, CodegenError, CodegenOptions, CodegenOutput, GeneratedFile,
    IndentWriter,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldDef, FieldKey, IrModule,
    LiteralValue, MapDef, Occurrence, Primitive, StructDef, StructEncoding, TypeDef, TypeRef,
};

pub struct PhpBackend;

impl Backend for PhpBackend {
    fn language_name(&self) -> &str {
        "PHP"
    }
    fn file_extension(&self) -> &str {
        "php"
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
        cddlc_codegen::check_rest_keys(module, opts, "PHP", true)?;
        cddlc_codegen::check_several_rests(module, "PHP", opts)?;
        assign_class_names(module);
        let name = module.name.as_str();
        let dir = format!("{name}-{}", if opts.is_json() { "json" } else { "cbor" });
        let ns = php_namespace(name, opts.namespace.as_deref());
        let cx = Cx { module, opts, ns };
        let mut files = vec![
            GeneratedFile {
                path: format!("{dir}/composer.json"),
                content: emit_composer(&cx, &dir),
            },
            GeneratedFile {
                path: format!("{dir}/phpunit.xml.dist"),
                content: emit_phpunit_xml(&cx),
            },
        ];
        let runtime_files = [
            ("Item", runtime::ITEM.to_owned()),
            ("Nil", runtime::NIL.to_owned()),
            ("CddlException", runtime::EXCEPTION.to_owned()),
            (
                "R",
                format!(
                    "{}{}",
                    runtime::R_COMMON,
                    if opts.is_json() {
                        runtime::R_JSON
                    } else {
                        runtime::R_CBOR
                    }
                ),
            ),
        ];
        for (class, src) in runtime_files {
            files.push(GeneratedFile {
                path: format!("{dir}/src/Runtime/{class}.php"),
                content: with_header(&cx, &src.replace("__NS__", &cx.ns)),
            });
        }
        for (_, def) in &module.types {
            let mut w = IndentWriter::new(4);
            let class = php_class(def.name());
            match def {
                TypeDef::Struct(s) => emit_struct(&mut w, &cx, s),
                TypeDef::Enum(e) => emit_enum(&mut w, &cx, e),
                TypeDef::Array(a) => emit_array(&mut w, &cx, a),
                TypeDef::Map(m) => emit_table(&mut w, &cx, m),
                TypeDef::Alias(a) => emit_alias(&mut w, &cx, a),
            }
            files.push(GeneratedFile {
                path: format!("{dir}/src/{class}.php"),
                content: file_head(&cx) + &w.finish(),
            });
        }
        files.push(GeneratedFile {
            path: format!("{dir}/tests/RoundtripTest.php"),
            content: emit_tests(&cx),
        });
        Ok(CodegenOutput { files })
    }
}

struct Cx<'a> {
    module: &'a IrModule,
    opts: &'a CodegenOptions,
    /// The package's namespace (`Iot\Sensor`), without a leading `\`.
    ns: String,
}

impl Cx<'_> {
    fn json(&self) -> bool {
        self.opts.is_json()
    }
    fn format(&self) -> &'static str {
        if self.json() {
            "JSON"
        } else {
            "CBOR"
        }
    }

    /// The PHP type a value of `ty` has: its declaration in a property or
    /// parameter. An alias is its target's type.
    fn php_type(&self, ty: &TypeRef) -> String {
        self.php_type_at(ty, 0)
    }

    fn php_type_at(&self, ty: &TypeRef, depth: usize) -> String {
        if depth > 16 {
            return "mixed".into();
        }
        match ty {
            TypeRef::Primitive(p) => primitive_type(p).into(),
            TypeRef::Tagged(_, inner) => self.php_type_at(inner, depth + 1),
            TypeRef::Named(n) => match self.module.get(n) {
                Some(TypeDef::Alias(a)) => self.php_type_at(&a.ty, depth + 1),
                Some(_) => php_class(n),
                None => "mixed".into(),
            },
            TypeRef::Choice(cs) => match or_null(cs) {
                Some(a) => match self.php_type_at(a, depth + 1).as_str() {
                    "mixed" => "mixed".into(),
                    t if t.contains("Rt\\Nil") => t.to_owned(),
                    t => format!("{t}|Rt\\Nil"),
                },
                None => "mixed".into(),
            },
        }
    }

    /// A member's declared type: nullable when optional, `array` when repeated.
    fn member_type(&self, ty: &TypeRef, occ: &Occurrence) -> String {
        if occ.is_repeated() {
            return "array".into();
        }
        let t = self.php_type(ty);
        if matches!(occ, Occurrence::Optional) {
            nullable(&t)
        } else {
            t
        }
    }

    /// Whether a value of `ty` may be null: an optional member of it that's
    /// there with the value null keeps it, as `Nil::Null`.
    fn may_be_null(&self, ty: &TypeRef) -> bool {
        self.php_type(ty).contains("Rt\\Nil")
            || matches!(self.module.get_named(ty), Some(TypeDef::Enum(e)) if e.variants.iter().any(is_nil))
    }
}

trait NamedLookup {
    fn get_named(&self, ty: &TypeRef) -> Option<&TypeDef>;
}

impl NamedLookup for IrModule {
    fn get_named(&self, ty: &TypeRef) -> Option<&TypeDef> {
        match ty {
            TypeRef::Named(n) => self.get(n),
            TypeRef::Tagged(_, inner) => self.get_named(inner),
            _ => None,
        }
    }
}

fn nullable(t: &str) -> String {
    if t == "mixed" {
        "mixed".into()
    } else if t.contains('|') {
        format!("{t}|null")
    } else {
        format!("?{t}")
    }
}

fn primitive_type(p: &Primitive) -> &'static str {
    match p {
        Primitive::Uint | Primitive::Int => "int",
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => "float",
        Primitive::Bool => "bool",
        Primitive::Tstr | Primitive::Bstr => "string",
        Primitive::Any => "Rt\\Item",
        Primitive::Null | Primitive::Undefined => "Rt\\Nil",
    }
}

// ── Names ─────────────────────────────────────────────────────────────────────

/// PHP's reserved words, which can't name a class, an enum case or a
/// namespace part (compared in lowercase: PHP's names ignore case), and `Rt`
/// and `R`, the runtime's namespace alias and class, which every generated
/// file imports.
const PHP_RESERVED: &[&str] = &[
    "__halt_compiler",
    "abstract",
    "and",
    "array",
    "as",
    "bool",
    "break",
    "callable",
    "case",
    "catch",
    "class",
    "clone",
    "const",
    "continue",
    "declare",
    "default",
    "die",
    "do",
    "echo",
    "else",
    "elseif",
    "empty",
    "enddeclare",
    "endfor",
    "endforeach",
    "endif",
    "endswitch",
    "endwhile",
    "enum",
    "eval",
    "exit",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "fn",
    "for",
    "foreach",
    "function",
    "global",
    "goto",
    "if",
    "implements",
    "include",
    "include_once",
    "instanceof",
    "insteadof",
    "int",
    "interface",
    "isset",
    "iterable",
    "list",
    "match",
    "mixed",
    "namespace",
    "never",
    "new",
    "null",
    "numeric",
    "object",
    "or",
    "parent",
    "print",
    "private",
    "protected",
    "public",
    "r",
    "readonly",
    "require",
    "require_once",
    "resource",
    "return",
    "rt",
    "self",
    "static",
    "string",
    "switch",
    "throw",
    "trait",
    "true",
    "try",
    "unset",
    "use",
    "var",
    "void",
    "while",
    "xor",
    "yield",
];

thread_local! {
    /// Each type's class in the module being generated, unique in any case:
    /// `eid` and the socket `$eid` would both be `Eid` (PHP's class names,
    /// and some file systems, ignore case).
    static CLASS_NAMES: std::cell::RefCell<std::collections::HashMap<String, String>> =
        Default::default();
}

/// Each of the module's types' class, by CDDL name: a second type with the
/// same name gets a number after it (`Eid2`). The interop harness and
/// reference application name the classes with it.
pub fn class_names(module: &IrModule) -> std::collections::HashMap<String, String> {
    let mut used = std::collections::HashSet::new();
    let mut names = std::collections::HashMap::new();
    for (_, def) in &module.types {
        let base = class_base(def.name());
        let mut c = base.clone();
        let mut i = 2;
        while !used.insert(c.to_lowercase()) {
            c = format!("{base}{i}");
            i += 1;
        }
        names.insert(def.name().to_string(), c);
    }
    names
}

fn assign_class_names(module: &IrModule) {
    let names = class_names(module);
    CLASS_NAMES.with(|m| *m.borrow_mut() = names);
}

/// The PHP type a value of `ty` has in the module's package (an alias is its
/// target's type; an inline choice of types is `mixed`).
pub fn php_value_type(module: &IrModule, ty: &TypeRef) -> String {
    let opts = CodegenOptions::default();
    let cx = Cx {
        module,
        opts: &opts,
        ns: String::new(),
    };
    with_class_names(module, || cx.php_type(ty))
}

/// Whether a table holds its entries as a list of `[key, value]` pairs (its
/// keys aren't plainly integers or strings).
pub fn table_is_pairs(module: &IrModule, m: &MapDef) -> bool {
    !matches!(php_value_type(module, &m.key_ty).as_str(), "int" | "string")
}

/// Runs `f` with the module's class names in place.
fn with_class_names<T>(module: &IrModule, f: impl FnOnce() -> T) -> T {
    let saved = CLASS_NAMES.with(|m| std::mem::replace(&mut *m.borrow_mut(), class_names(module)));
    let out = f();
    CLASS_NAMES.with(|m| *m.borrow_mut() = saved);
    out
}

/// Whether a choice is a backed enum (only text, or only integer, literals):
/// its cases are `T::Name`, not `T::name()`.
pub fn is_backed_enum(e: &EnumDef) -> bool {
    enum_form(e) != EnumForm::Class
}

/// A type's PHP class name: PascalCase, a leading digit after a `T`, a
/// reserved word with a `_` after it (`List_`), and a number after it when
/// another type has the name.
pub fn php_class(name: &str) -> String {
    CLASS_NAMES
        .with(|m| m.borrow().get(name).cloned())
        .unwrap_or_else(|| class_base(name))
}

fn class_base(name: &str) -> String {
    let mut s = to_pascal_case(name);
    if let Some(rest) = s.strip_prefix('_') {
        if rest.starts_with(|c: char| c.is_ascii_digit()) {
            s = format!("T{rest}");
        }
    }
    if s.is_empty() {
        s = "Type".into();
    }
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, 'T');
    }
    if PHP_RESERVED.contains(&s.to_lowercase().as_str()) {
        s.push('_');
    }
    s
}

/// The package's namespace: `--namespace` (`acme.iot` → `Acme\Iot`), else the
/// module name in PascalCase.
pub fn php_namespace(module: &str, namespace: Option<&str>) -> String {
    namespace
        .unwrap_or(module)
        .split(['.', '\\', '/'])
        .filter(|p| !p.is_empty())
        .map(class_base)
        .collect::<Vec<_>>()
        .join("\\")
}

/// A member's PHP property: lowerCamelCase, a leading digit after an `m`
/// (`"2nd"` is `m2nd`), and `this`, which can't name a parameter, as `this_`.
pub fn php_prop(name: &str) -> String {
    let pascal = to_pascal_case(name);
    let pascal = match pascal.strip_prefix('_') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => format!("m{rest}"),
        _ => pascal,
    };
    let mut chars = pascal.chars();
    let s = match chars.next() {
        None => "value".to_owned(),
        Some(f) if f.is_ascii_digit() => format!("m{pascal}"),
        Some(f) => f.to_lowercase().collect::<String>() + chars.as_str(),
    };
    if s == "this" {
        "this_".into()
    } else {
        s
    }
}

/// The static methods every type has: a choice's variant constructor with
/// one of these names gets a `_` after it.
const TYPE_METHODS: &[&str] = &[
    "validate", "toraw", "fromraw", "encode", "decode", "cases", "from", "tryfrom",
];

/// A choice variant's constructor (`Shape::circle(...)`) or enum case.
pub fn php_variant_method(name: &str) -> String {
    let p = php_prop(name);
    if TYPE_METHODS.contains(&p.to_lowercase().as_str()) || p == "this_" {
        format!("{}_", p.trim_end_matches('_'))
    } else {
        p
    }
}

/// An enum case's name: PascalCase, and a reserved word, or `class`, with a
/// `_` after it.
pub fn php_case(name: &str) -> String {
    class_base(name)
}

/// A PHP string literal holding these bytes: double-quoted, with escapes for
/// anything outside printable ASCII.
pub fn php_bytes(b: &[u8]) -> String {
    let mut out = String::from("\"");
    for &c in b {
        match c {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'$' => out.push_str("\\$"),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(c as char),
            _ => out.push_str(&format!("\\x{c:02x}")),
        }
    }
    out.push('"');
    out
}

pub fn php_str(s: &str) -> String {
    php_bytes(s.as_bytes())
}

/// A PHP int literal. A uint above PHP_INT_MAX is its 64-bit pattern, as the
/// runtime holds it.
pub fn php_int(n: i128) -> String {
    let n = if n > i64::MAX as i128 {
        (n as u64) as i64 as i128
    } else {
        n
    };
    if n == i64::MIN as i128 {
        "PHP_INT_MIN".into()
    } else {
        n.to_string()
    }
}

pub fn php_float(f: f64) -> String {
    if f.is_nan() {
        return "NAN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "INF".into() } else { "-INF".into() };
    }
    let s = format!("{f:?}");
    if s.contains(['.', 'e', 'E']) {
        s
    } else {
        format!("{s}.0")
    }
}

// ── Files ─────────────────────────────────────────────────────────────────────

/// The generated-file header, after `<?php`.
fn with_header(cx: &Cx, src: &str) -> String {
    let body = src.strip_prefix("<?php\n").unwrap_or(src);
    let mut out = String::from("<?php\n\n");
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash) {
        out.push_str(&l);
        out.push('\n');
    }
    out.push_str(body);
    out
}

/// The start of a type's file: header, strict types, namespace and the
/// runtime's alias.
fn file_head(cx: &Cx) -> String {
    let mut s = String::from("<?php\n\n");
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(&format!(
        "// Format: {}; PHP 8.1+\n",
        if cx.json() {
            "JSON (RFC 8259)"
        } else {
            "CBOR (RFC 8949)"
        }
    ));
    if cx.opts.dcbor {
        s.push_str("// Encoding: deterministic (dCBOR)\n");
    }
    s.push_str(&format!(
        "\ndeclare(strict_types=1);\n\nnamespace {};\n\nuse {}\\Runtime as Rt;\nuse {}\\Runtime\\R;\n\n",
        cx.ns, cx.ns, cx.ns
    ));
    s
}

fn emit_composer(cx: &Cx, dir: &str) -> String {
    let pkg: String = dir
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let header: Vec<String> =
        cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash)
            .into_iter()
            .map(|l| format!("    {}", json_str(l.trim_start_matches("//").trim_start())))
            .collect();
    let ns_json = cx.ns.replace('\\', "\\\\");
    format!(
        r#"{{
  "//": [
{header}
  ],
  "name": "cddlc/{pkg}",
  "description": "{name} types for {fmt}, @generated by cddlc",
  "type": "library",
  "require": {{
    "php": ">=8.1",
    "ext-mbstring": "*"
  }},
  "require-dev": {{
    "phpunit/phpunit": "^10.5"
  }},
  "autoload": {{
    "psr-4": {{
      "{ns_json}\\": "src/"
    }}
  }},
  "autoload-dev": {{
    "psr-4": {{
      "{ns_json}\\Tests\\": "tests/"
    }}
  }},
  "config": {{
    "sort-packages": true
  }}
}}
"#,
        header = header.join(",\n"),
        name = cx.module.name,
        fmt = cx.format(),
    )
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn emit_phpunit_xml(cx: &Cx) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str(&cddlc_codegen::header_text(
        cx.opts,
        cddlc_codegen::CommentStyle::Xml,
    ));
    s.push_str(
        r#"<phpunit bootstrap="vendor/autoload.php" colors="false" failOnWarning="true" failOnRisky="true">
  <testsuites>
    <testsuite name="roundtrip">
      <directory>tests</directory>
    </testsuite>
  </testsuites>
</phpunit>
"#,
    );
    s
}

fn doc(w: &mut IndentWriter, d: Option<&str>, fallback: &str, deprecated: bool) {
    w.line("/**");
    match d {
        Some(text) if !text.trim().is_empty() => {
            for l in text.lines() {
                let l = l.replace("*/", "* /");
                if l.trim().is_empty() {
                    w.line(" *");
                } else {
                    w.line(&format!(" * {l}"));
                }
            }
        }
        _ => w.line(&format!(" * {fallback}")),
    }
    if deprecated {
        w.line(" *");
        w.line(" * @deprecated");
    }
    w.line(" */");
}

// ── Values ────────────────────────────────────────────────────────────────────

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

/// The other alternative of a choice of one type and `null`.
fn or_null(cs: &[TypeRef]) -> Option<&TypeRef> {
    let is_null = |t: &TypeRef| matches!(t, TypeRef::Primitive(Primitive::Null));
    match cs {
        [a, b] if is_null(b) && !is_null(a) => Some(a),
        [a, b] if is_null(a) && !is_null(b) => Some(b),
        _ => None,
    }
}

/// A PHP expression for the item of the PHP value `x` of type `ty`, its PHP
/// type checked.
fn to_raw(ty: &TypeRef, x: &str, at: &str) -> String {
    let at_lit = php_str(at);
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => format!("R::uint(R::wantInt({x}, {at_lit}))"),
            Primitive::Int => format!("R::int(R::wantInt({x}, {at_lit}))"),
            Primitive::Float16 => format!("R::f16(R::wantFloat({x}, {at_lit}), {at_lit})"),
            Primitive::Float32 => format!("R::f32(R::wantFloat({x}, {at_lit}))"),
            Primitive::Float64 | Primitive::Float => format!("R::f64(R::wantFloat({x}, {at_lit}))"),
            Primitive::Bool => format!("R::bool(R::wantBool({x}, {at_lit}))"),
            Primitive::Tstr => format!("R::text(R::wantText({x}, {at_lit}))"),
            Primitive::Bstr => format!("R::bytes(R::wantBytes({x}, {at_lit}))"),
            // Already an item (dgtlrift/cddlc#178).
            Primitive::Any => format!("R::wantItem({x}, {at_lit})"),
            Primitive::Null | Primitive::Undefined => format!("R::nil({x}, {at_lit})"),
        },
        TypeRef::Named(n) => format!("{}::toRaw({x})", php_class(n)),
        TypeRef::Tagged(tag, inner) => {
            format!(
                "R::tag({}, {})",
                php_int(tag.0 as i128),
                to_raw(inner, x, at)
            )
        }
        // One type or null: the type's item unless it's Nil::Null.
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "({x} === Rt\\Nil::Null ? R::null() : {})",
            to_raw(or_null(cs).unwrap(), x, at)
        ),
        // A choice of named and primitive types: a named type's value by its
        // class (webdriver-bidi's `(script.LocalValue / text)`).
        TypeRef::Choice(cs) if is_named_choice(cs) => {
            let mut out = format!("R::fromPhp({x}, {at_lit})");
            for c in cs.iter().rev() {
                if let TypeRef::Named(n) = c {
                    let class = php_class(n);
                    out = format!("({x} instanceof {class} ? {class}::toRaw({x}) : {out})");
                }
            }
            out
        }
        TypeRef::Choice(_) => format!("R::fromPhp({x}, {at_lit})"),
    }
}

/// A choice of named and primitive types, with a named one.
fn is_named_choice(cs: &[TypeRef]) -> bool {
    cs.iter().any(|c| matches!(c, TypeRef::Named(_)))
        && cs
            .iter()
            .all(|c| matches!(c, TypeRef::Named(_) | TypeRef::Primitive(_)))
}

/// A PHP expression reading the item `item` as a value of `ty`, its kind
/// checked.
fn from_raw(ty: &TypeRef, item: &str, at: &str) -> String {
    let at_lit = php_str(at);
    match ty {
        TypeRef::Primitive(Primitive::Any) => item.to_owned(),
        TypeRef::Primitive(p) => {
            let f = match p {
                Primitive::Any => unreachable!(),
                Primitive::Uint => "asUint",
                Primitive::Int => "asInt",
                Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
                    "asFloat"
                }
                Primitive::Bool => "asBool",
                Primitive::Tstr => "asText",
                Primitive::Bstr => "asBytes",
                Primitive::Null | Primitive::Undefined => "asNull",
            };
            format!("R::{f}({item}, {at_lit})")
        }
        TypeRef::Named(n) => format!("{}::fromRaw({item})", php_class(n)),
        TypeRef::Tagged(tag, inner) => from_raw(
            inner,
            &format!("R::untag({item}, {}, {at_lit})", php_int(tag.0 as i128)),
            at,
        ),
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "R::orNull({item}, static fn (Rt\\Item $x) => {})",
            from_raw(or_null(cs).unwrap(), "$x", at)
        ),
        // The first alternative that reads the item.
        TypeRef::Choice(cs) if is_named_choice(cs) => {
            let alts: Vec<String> = cs
                .iter()
                .map(|c| format!("static fn (Rt\\Item $x) => {}", from_raw(c, "$x", at)))
                .collect();
            format!("R::firstOf({item}, [{}])", alts.join(", "))
        }
        TypeRef::Choice(_) => format!("R::toPhp({item})"),
    }
}

/// A map key's item: text, or an integer key as an integer (JSON's keys are
/// text; the codec writes an integer key as its digits).
fn key_item(key: &FieldKey) -> String {
    match key {
        FieldKey::Text(t) => format!("R::text({})", php_str(t)),
        other => format!("R::int({})", cddlc_codegen::field_key_json(other)),
    }
}

/// A table key read from its item: an integer key type also takes its
/// decimal text (as JSON writes it).
fn key_from_raw(cx: &Cx, ty: &TypeRef, item: &str, at: &str) -> String {
    let int_enum =
        matches!(cx.module.get_named(ty), Some(TypeDef::Enum(e)) if enum_form(e) == EnumForm::Int);
    if cx.php_type(ty) == "int"
        && matches!(base_primitive(ty), Some(Primitive::Uint | Primitive::Int))
    {
        format!("R::asIntKey({item}, {})", php_str(at))
    } else if cx.json() && (int_enum || cx.php_type(ty) == "int") {
        // JSON writes an integer key as text: read it back as the integer.
        from_raw(ty, &format!("R::keyItem({item})"), at)
    } else {
        from_raw(ty, item, at)
    }
}

// ── Constraints ───────────────────────────────────────────────────────────────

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

fn php_literal(v: &LiteralValue, p: &Primitive) -> Option<String> {
    Some(match v {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Text(s) => php_str(s),
        LiteralValue::Uint(n) if is_float(p) => php_float(*n as f64),
        LiteralValue::Int(n) if is_float(p) => php_float(*n as f64),
        LiteralValue::Uint(n) => php_int(*n as i128),
        LiteralValue::Int(n) => php_int(*n as i128),
        LiteralValue::Float(f) => php_float(*f),
        LiteralValue::Bytes(b) => php_bytes(b),
        LiteralValue::Null => return None,
    })
}

/// A PHP boolean expression that holds when `x` (a value of primitive `p`)
/// meets the constraint, or `None` when it doesn't apply.
fn php_check(c: &Constraint, p: &Primitive, x: &str) -> Option<String> {
    // strlen counts bytes: CDDL's .size on text is its UTF-8 length.
    let len_ok = matches!(p, Primitive::Tstr | Primitive::Bstr);
    let is_uint = matches!(p, Primitive::Uint);
    let numeric = matches!(p, Primitive::Uint | Primitive::Int) || is_float(p);
    // A uint above PHP_INT_MAX is a negative int: compare unsigned.
    let ge = |lo: i128| {
        if is_uint {
            format!("R::ule({}, {x})", php_int(lo))
        } else if is_float(p) {
            format!("{x} >= {}", php_float(lo as f64))
        } else {
            format!("{x} >= {}", php_int(lo))
        }
    };
    let le = |hi: i128, inclusive: bool| {
        let op = if inclusive { "<=" } else { "<" };
        if is_uint {
            if inclusive {
                format!("R::ule({x}, {})", php_int(hi))
            } else {
                format!("R::ult({x}, {})", php_int(hi))
            }
        } else if is_float(p) {
            format!("{x} {op} {}", php_float(hi as f64))
        } else {
            format!("{x} {op} {}", php_int(hi))
        }
    };
    let join = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join(" && "));
    match c {
        Constraint::SizeExact(n) if len_ok => Some(format!("strlen({x}) === {n}")),
        Constraint::SizeRange { min, max } if len_ok => {
            let mut parts = Vec::new();
            if let Some(lo) = min {
                parts.push(format!("strlen({x}) >= {lo}"));
            }
            if let Some(hi) = max {
                parts.push(format!("strlen({x}) <= {hi}"));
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
                parts.push(ge(lo as i128));
            }
            match max {
                Some(hi) if is_uint && *hi < 0 => return Some("false".into()),
                Some(hi) => parts.push(le(*hi as i128, *inclusive)),
                None => {}
            }
            join(parts)
        }
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } if numeric => {
            if min.is_some_and(|lo| matches!(p, Primitive::Int) && lo > i64::MAX as u64) {
                return Some("false".into());
            }
            let mut parts = Vec::new();
            if let Some(lo) = min.filter(|lo| *lo > 0) {
                parts.push(ge(lo as i128));
            }
            if let Some(hi) = max.filter(|hi| is_uint || is_float(p) || *hi <= i64::MAX as u64) {
                parts.push(le(hi as i128, *inclusive));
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
                parts.push(format!("{x} {ge} {}", php_float(*lo)));
            }
            if let Some(hi) = max {
                parts.push(format!("{x} {le} {}", php_float(*hi)));
            }
            join(parts)
        }
        // Numbers compare by value (an int literal on a float member), the
        // others exactly.
        Constraint::Eq(v) if literal_fits(v, p) => php_literal(v, p).map(|l| {
            if numeric {
                format!("{x} == {l}")
            } else {
                format!("{x} === {l}")
            }
        }),
        Constraint::Ne(v) if literal_fits(v, p) => php_literal(v, p).map(|l| {
            if numeric {
                format!("{x} != {l}")
            } else {
                format!("{x} !== {l}")
            }
        }),
        // `.bits` (dgtlrift/cddlc#107): no bit outside the mask is set.
        Constraint::Bits(bits) if is_uint => Some(format!(
            "({x} & ~{}) === 0",
            php_int(cddlc_codegen::bits_mask_u64(bits) as i128)
        )),
        Constraint::Bits(bits) if matches!(p, Primitive::Bstr) => Some(format!(
            "R::bitsIn({x}, {})",
            php_bytes(&cddlc_codegen::bits_mask_bytes(bits))
        )),
        // `.regexp`: PCRE, matching the whole text.
        Constraint::Regexp { pattern, .. } if matches!(p, Primitive::Tstr) => Some(format!(
            "preg_match({}, {x}) === 1",
            php_str(&format!("\x01\\A(?:{pattern})\\z\x01u"))
        )),
        _ => None,
    }
}

fn bounds_description<T: std::fmt::Display>(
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

fn describe(c: &Constraint) -> String {
    match c {
        Constraint::SizeExact(n) => format!("length must be {n}"),
        Constraint::SizeRange { min, max } => bounds_description("length", *min, *max, true),
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } => bounds_description("value", *min, *max, *inclusive),
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } => bounds_description("value", *min, *max, *inclusive),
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
        Constraint::Bits(_) => "has a bit .bits doesn't allow".into(),
        Constraint::Regexp { pattern, .. } => format!("must match /{pattern}/"),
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

/// Throws unless `x` meets each constraint that applies to it. `step` is a
/// PHP expression for its step from the value being checked (`'.temp'`), so a
/// decode error says where (dgtlrift/cddlc#164).
fn emit_checks(
    w: &mut IndentWriter,
    ty: &TypeRef,
    constraints: &[Constraint],
    x: &str,
    at: &str,
    step: &str,
) {
    let Some(p) = base_primitive(ty) else { return };
    for c in constraints {
        if let Some(check) = php_check(c, p, x) {
            w.line(&format!(
                "if (!({check})) {{ R::violated({}, {}, {step}); }}",
                php_str(at),
                php_str(&describe(c))
            ));
        }
    }
}

/// `expr`, a step down from where the decoder is: an error in it says where.
fn step(step: &str, expr: &str) -> String {
    format!("R::step({step}, static fn () => {expr})")
}

/// A map member's step, as a PHP string literal.
fn member_step(cx: &Cx, key: &FieldKey) -> String {
    php_str(&cddlc_codegen::path_step(key, cx.json()))
}

/// Throws unless a repeated member's item count, `n`, is within its bounds
/// (dgtlrift/cddlc#134).
fn emit_repeat_check(w: &mut IndentWriter, occ: &Occurrence, n: &str, at: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    let at = php_str(at);
    if min > 0 {
        w.line(&format!(
            "if ({n} < {min}) {{ R::fail({at}, 'needs at least {min} items, got ' . {n}); }}"
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if ({n} > {max}) {{ R::fail({at}, 'has more than {max} items, got ' . {n}); }}"
        ));
    }
}

/// `encode` / `decode`, shared by every type.
fn emit_encode_decode(w: &mut IndentWriter, cx: &Cx, t: &str, value_type: &str) {
    let f = cx.format();
    w.blank();
    w.line(&format!(
        "/** Encodes a {t} as {f}; throws Rt\\CddlException if it breaks a constraint. */"
    ));
    w.line("public static function encode(mixed $v): string");
    w.line("{");
    w.line("    return R::encode(self::toRaw($v));");
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Decodes a {t} from {f}; throws Rt\\CddlException on invalid input. */"
    ));
    w.line(&format!(
        "public static function decode(string $data): {value_type}"
    ));
    w.line("{");
    w.line("    return self::fromRaw(R::decode($data));");
    w.line("}");
}

/// The item a type writes: its tag around `raw`, if it has one.
fn tagged(tag: Option<cddlc_ir::CborTag>, raw: &str) -> String {
    match tag {
        Some(t) => format!("R::tag({}, {raw})", php_int(t.0 as i128)),
        None => raw.to_owned(),
    }
}

/// The item a type reads: `$raw` with its tag taken off, if it has one.
fn untagged(tag: Option<cddlc_ir::CborTag>, t: &str) -> String {
    match tag {
        Some(tag) => format!("R::untag($raw, {}, {})", php_int(tag.0 as i128), php_str(t)),
        None => "$raw".into(),
    }
}

// ── Struct ────────────────────────────────────────────────────────────────────

/// A member's default in the constructor: none when required.
fn member_default(f: &FieldDef) -> Option<&'static str> {
    match &f.occurrence {
        Occurrence::Optional => Some("null"),
        o if o.is_repeated() && cddlc_codegen::repeat_bounds(o).0 == 0 => Some("[]"),
        _ => None,
    }
}

fn emit_struct(w: &mut IndentWriter, cx: &Cx, s: &StructDef) {
    let t = php_class(&s.name);
    let kind = if s.encoding == StructEncoding::Array {
        "array"
    } else {
        "map"
    };
    doc(
        w,
        s.doc.as_deref(),
        &format!("The {} {kind}.", s.name),
        s.deprecated,
    );
    w.line(&format!("final class {t}"));
    w.line("{");
    w.indent();

    // The constructor: required members first, then those with a default.
    let mut params: Vec<(String, Option<&str>, String)> = Vec::new();
    for f in &s.fields {
        let ty = cx.member_type(&f.ty, &f.occurrence);
        let docty = if f.occurrence.is_repeated() {
            format!("list<{}>", cx.php_type(&f.ty))
        } else {
            String::new()
        };
        params.push((
            format!("public {ty} ${}", php_prop(&f.name)),
            member_default(f),
            docty,
        ));
    }
    for r in s.rest.iter().chain(&s.more_rests) {
        let docty = if !rest_pairs(cx, s, r) {
            format!("array<string, {}>", cx.php_type(&r.val_ty))
        } else {
            // Keys of their own type, as [key, value] pairs: a PHP array's
            // keys can't hold `1` and `"1"` apart (dgtlrift/cddlc#181).
            format!(
                "list<array{{0: {}, 1: {}}}>",
                cx.php_type(&r.key_ty),
                cx.php_type(&r.val_ty)
            )
        };
        params.push((
            format!("public array ${}", php_prop(&r.name)),
            Some("[]"),
            docty,
        ));
    }
    let docs: Vec<String> = params
        .iter()
        .filter(|(_, _, d)| !d.is_empty())
        .map(|(p, _, d)| {
            let var = p.rsplit(' ').next().unwrap_or("");
            format!(" * @param {d} {var}")
        })
        .collect();
    if !docs.is_empty() {
        w.line("/**");
        for d in docs {
            w.line(&d);
        }
        w.line(" */");
    }
    w.line("public function __construct(");
    w.indent();
    for (p, d, _) in params.iter().filter(|(_, d, _)| d.is_none()) {
        let _ = d;
        w.line(&format!("{p},"));
    }
    for (p, d, _) in params.iter().filter(|(_, d, _)| d.is_some()) {
        w.line(&format!("{p} = {},", d.unwrap()));
    }
    w.dedent();
    w.line(") {");
    w.line("}");
    w.blank();

    // validate
    w.line("/** Checks each member's CDDL constraints; throws Rt\\CddlException if one fails. */");
    w.line("public static function validate(mixed $v): self");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$v = R::wantObject($v, self::class, {});",
        php_str(&t)
    ));
    for (i, f) in s.fields.iter().enumerate() {
        let m = format!("$v->{}", php_prop(&f.name));
        let at = format!("{t}.{}", f.name);
        let st = if s.encoding == StructEncoding::Array {
            php_str(&format!("[{i}]"))
        } else {
            member_step(cx, &f.key)
        };
        match &f.occurrence {
            Occurrence::Optional => {
                let mut inner = IndentWriter::new(4);
                emit_checks(&mut inner, &f.ty, &f.constraints, &m, &at, &st);
                let body = inner.finish();
                if !body.trim().is_empty() {
                    w.line(&format!("if ({m} !== null) {{"));
                    w.indent();
                    for l in body.lines() {
                        w.line(l);
                    }
                    w.dedent();
                    w.line("}");
                }
            }
            o if o.is_repeated() => {
                w.line(&format!("R::wantList({m}, {});", php_str(&at)));
                emit_repeat_check(w, o, &format!("count({m})"), &at);
                let mut inner = IndentWriter::new(4);
                emit_checks(
                    &mut inner,
                    &f.ty,
                    &f.constraints,
                    "$x",
                    &at,
                    &format!("{st} . '[' . $i . ']'"),
                );
                let body = inner.finish();
                if !body.trim().is_empty() {
                    w.line(&format!("foreach ({m} as $i => $x) {{"));
                    w.indent();
                    for l in body.lines() {
                        w.line(l);
                    }
                    w.dedent();
                    w.line("}");
                }
            }
            _ => emit_checks(w, &f.ty, &f.constraints, &m, &at, &st),
        }
    }
    // The map's other entries (dgtlrift/cddlc#82): text keys no member has.
    for r in s.rest.iter().chain(&s.more_rests) {
        let m = format!("$v->{}", php_prop(&r.name));
        let at = format!("{t}.{}", r.name);
        let named = named_keys(s);
        if !rest_pairs(cx, s, r) {
            w.line(&format!("foreach ({m} as $k => $x) {{"));
            w.indent();
            w.line(&format!(
                "if (in_array((string) $k, [{named}], true)) {{ R::fail({}, 'other entry ' . $k . ' is a named member\\'s key'); }}",
                php_str(&at)
            ));
            w.dedent();
            w.line("}");
        } else {
            let (texts, ints) = typed_named_keys(cx, s);
            w.line(&format!("R::wantList({m}, {});", php_str(&at)));
            w.line(&format!("foreach ({m} as [$k, $x]) {{"));
            w.indent();
            w.line(&format!(
                "if (R::isNamedKey({}, [{texts}], [{ints}])) {{ R::fail({}, 'other entry is a named member\\'s key'); }}",
                to_raw(&r.key_ty, "$k", &format!("{at} key")),
                php_str(&at)
            ));
            w.dedent();
            w.line("}");
        }
        if !s.more_rests.is_empty() {
            // Each of several members has its fewest and most entries
            // (dgtlrift/cddlc#136).
            let (min, max) = cddlc_ir::member_bounds(&r.occurrence);
            if min > 0 {
                w.line(&format!(
                    "if (count({m}) < {min}) {{ R::fail({}, 'needs at least {min} entries, got ' . count({m})); }}",
                    php_str(&at)
                ));
            }
            if let Some(max) = max {
                w.line(&format!(
                    "if (count({m}) > {max}) {{ R::fail({}, 'has more than {max} entries'); }}",
                    php_str(&at)
                ));
            }
        } else if matches!(r.occurrence, Occurrence::OneOrMore { .. }) {
            w.line(&format!(
                "if (count({m}) === 0) {{ R::fail({}, 'needs at least one other entry'); }}",
                php_str(&at)
            ));
        }
    }
    w.line("return $v;");
    w.dedent();
    w.line("}");
    w.blank();

    if s.encoding == StructEncoding::Array {
        emit_record_raw(w, s, &t);
    } else {
        emit_map_raw(w, cx, s, &t);
    }
    emit_encode_decode(w, cx, &t, "self");
    if !s.more_rests.is_empty() {
        emit_wire_order(w, s);
    }
    w.dedent();
    w.line("}");
}

/// A map with several computed members' walk over its other entries in wire
/// order, with the member each went to (dgtlrift/cddlc#136). Methods, so a
/// member named `others` doesn't clash.
fn emit_wire_order(w: &mut IndentWriter, s: &StructDef) {
    let members: Vec<String> = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| php_prop(&r.name))
        .collect();
    w.blank();
    w.line("/**");
    w.line(" * The order the other entries were decoded in: [member, index] for each, the");
    w.line(" * member's property name and the entry's place in it; empty for a value built");
    w.line(" * in code. It is kept beside the value, not in it, so comparisons leave it out.");
    w.line(" *");
    w.line(" * @return list<array{0: string, 1: int}>");
    w.line(" */");
    w.line("public function otherOrder(): array");
    w.line("{");
    w.line("    return R::wireOrder($this);");
    w.line("}");
    w.blank();
    w.line("/**");
    w.line(" * The other entries as ['member' => name, 'key' => k, 'value' => x]: in the order");
    w.line(" * they were decoded, then any others, each member's in turn.");
    w.line(" *");
    w.line(" * @return list<array{member: string, key: mixed, value: mixed}>");
    w.line(" */");
    w.line("public function others(): array");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$lists = [{}];",
        members
            .iter()
            .map(|m| format!("{} => $this->{m}", php_str(m)))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    w.line("$out = [];");
    w.line("$seen = [];");
    w.line("foreach ($this->otherOrder() as [$m, $i]) {");
    w.line("    if (isset($lists[$m][$i]) && !isset($seen[$m . '#' . $i])) {");
    w.line("        $seen[$m . '#' . $i] = true;");
    w.line("        $out[] = ['member' => $m, 'key' => $lists[$m][$i][0], 'value' => $lists[$m][$i][1]];");
    w.line("    }");
    w.line("}");
    w.line("foreach ($lists as $m => $list) {");
    w.line("    foreach ($list as $i => $e) {");
    w.line("        if (!isset($seen[$m . '#' . $i])) {");
    w.line("            $out[] = ['member' => $m, 'key' => $e[0], 'value' => $e[1]];");
    w.line("        }");
    w.line("    }");
    w.line("}");
    w.line("return $out;");
    w.dedent();
    w.line("}");
}

/// The member keys of a map, as a PHP list of their texts.
/// Whether a map's other entries have text keys, rather than integers or a
/// choice (dgtlrift/cddlc#181).
/// Whether an inline choice takes any text: a computed key of it is then text
/// no member has (RFC 9581's `* (int/tstr) => any`, whose `-1` is a member's
/// key, dgtlrift/cddlc#435).
fn choice_takes_text(cs: &[TypeRef]) -> bool {
    cs.iter()
        .any(|c| matches!(c, TypeRef::Primitive(Primitive::Tstr)))
}

fn rest_text(cx: &Cx, r: &cddlc_ir::MapRest) -> bool {
    cddlc_codegen::rest_keys_are_text(r, cx.module)
}

/// Whether a member with computed keys holds [key, value] pairs rather than
/// an array from text key to value: when its keys aren't text, or when the map
/// has several such members (dgtlrift/cddlc#136).
fn rest_pairs(cx: &Cx, s: &StructDef, r: &cddlc_ir::MapRest) -> bool {
    !s.more_rests.is_empty() || !rest_text(cx, r)
}

/// The named members' keys by type, as PHP list items: texts, and integers
/// as their decimal text.
fn typed_named_keys(cx: &Cx, s: &StructDef) -> (String, String) {
    let mut texts = Vec::new();
    let mut ints = Vec::new();
    for f in &s.fields {
        match &f.key {
            // JSON's keys are all text (dgtlrift/cddlc#136).
            k if cx.json() => texts.push(php_str(&cddlc_codegen::field_key_json(k))),
            cddlc_ir::FieldKey::Text(t) => texts.push(php_str(t)),
            cddlc_ir::FieldKey::Int(i) => ints.push(php_str(&i.to_string())),
            cddlc_ir::FieldKey::Uint(u) => ints.push(php_str(&u.to_string())),
        }
    }
    (texts.join(", "), ints.join(", "))
}

fn named_keys(s: &StructDef) -> String {
    s.fields
        .iter()
        .map(|f| php_str(&cddlc_codegen::field_key_json(&f.key)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn struct_fields<'a>(s: &'a StructDef, cx: &Cx) -> Vec<&'a FieldDef> {
    let mut fs: Vec<_> = s.fields.iter().collect();
    if cx.opts.dcbor {
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
    }
    fs
}

/// A map's `toRaw` / `fromRaw`.
fn emit_map_raw(w: &mut IndentWriter, cx: &Cx, s: &StructDef, t: &str) {
    w.line(&format!(
        "/** A {t} as a map item, its members in schema order. */"
    ));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.indent();
    w.line("$v = self::validate($v);");
    w.line("$m = [];");
    for f in struct_fields(s, cx) {
        let m = format!("$v->{}", php_prop(&f.name));
        let at = format!("{t}.{}", f.name);
        let key = key_item(&f.key);
        match &f.occurrence {
            Occurrence::Optional => w.line(&format!(
                "if ({m} !== null) {{ $m[] = [{key}, {}]; }}",
                to_raw(&f.ty, &m, &at)
            )),
            o if o.is_repeated() => w.line(&format!(
                "$m[] = [{key}, R::array(array_map(static fn ($x) => {}, {m}))];",
                to_raw(&f.ty, "$x", &at)
            )),
            _ => w.line(&format!("$m[] = [{key}, {}];", to_raw(&f.ty, &m, &at))),
        }
    }
    for r in s.rest.iter().chain(&s.more_rests) {
        let m = format!("$v->{}", php_prop(&r.name));
        let at = format!("{t}.{}", r.name);
        w.line("$rest = [];");
        if !rest_pairs(cx, s, r) {
            w.line(&format!("foreach ({m} as $k => $x) {{"));
            w.line(&format!(
                "    $rest[] = [R::text(R::wantText((string) $k, {})), {}];",
                php_str(&format!("{at} key")),
                to_raw(&r.val_ty, "$x", &at)
            ));
        } else {
            w.line(&format!("foreach ({m} as [$k, $x]) {{"));
            w.line(&format!(
                "    $rest[] = [{}, {}];",
                to_raw(&r.key_ty, "$k", &format!("{at} key")),
                to_raw(&r.val_ty, "$x", &at)
            ));
        }
        w.line("}");
        w.line("array_push($m, ...$rest);");
        // dCBOR: the other entries among the named members, all in the
        // order of their encoded keys (dgtlrift/cddlc#506).
        if cx.opts.dcbor {
            w.line("$m = R::sortPairs($m);");
        }
    }
    w.line(&format!("return {};", tagged(s.tagged, "R::map($m)")));
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "/** Reads a {t} from a map item, checking each member's kind and constraints. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line(&format!("$map = {};", untagged(s.tagged, t)));
    let typed = s.rest.as_ref().is_some_and(|r| rest_pairs(cx, s, r));
    if typed {
        // `1` and `"1"` may both be keys: the named members are those whose
        // keys match by type (dgtlrift/cddlc#181).
        let (texts, ints) = typed_named_keys(cx, s);
        w.line(&format!(
            "$m = R::namedMembers($map, {}, [{texts}], [{ints}]);",
            php_str(t)
        ));
    } else {
        w.line(&format!("$m = R::asMap($map, {});", php_str(t)));
    }
    // A map has only the members its schema gives it (RFC 8610 §3.5;
    // dgtlrift/cddlc#102), unless it has other entries.
    if s.rest.is_none() {
        w.line(&format!(
            "R::onlyNamed($m, [{}], {});",
            named_keys(s),
            php_str(t)
        ));
    }
    // A member the map lacks is an error at the map.
    let required: Vec<String> = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .map(|f| php_str(&cddlc_codegen::field_key_json(&f.key)))
        .collect();
    if !required.is_empty() {
        w.line(&format!(
            "R::requireAll($m, [{}], {}, $map);",
            required.join(", "),
            php_str(t)
        ));
    }
    let mut args = Vec::new();
    for f in &s.fields {
        let prop = php_prop(&f.name);
        let key = php_str(&cddlc_codegen::field_key_json(&f.key));
        let at = format!("{t}.{}", cddlc_codegen::field_key_json(&f.key));
        let st = member_step(cx, &f.key);
        let expr = match &f.occurrence {
            // A null that's there is kept for a member that may be null
            // (dgtlrift/cddlc#268); for any other, it means absent.
            Occurrence::Optional => format!(
                "R::present($m, {key}{}) ? {} : null",
                if cx.may_be_null(&f.ty) { ", true" } else { "" },
                step(&st, &from_raw(&f.ty, &format!("$m[{key}]"), &at))
            ),
            o if o.is_repeated() => format!(
                "R::present($m, {key}) ? {} : []",
                step(
                    &st,
                    &format!(
                        "R::each(R::asArray($m[{key}], {}), static fn (Rt\\Item $x) => {})",
                        php_str(&at),
                        from_raw(&f.ty, "$x", &at)
                    )
                )
            ),
            _ => step(&st, &from_raw(&f.ty, &format!("$m[{key}]"), &at)),
        };
        args.push(format!("{prop}: {expr}"));
    }
    if !s.more_rests.is_empty() {
        emit_routed_rests(w, cx, s, t);
        for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            args.push(format!("{}: $rest{i}", php_prop(&r.name)));
        }
        emit_new_self_ordered(w, &args);
        w.dedent();
        w.line("}");
        return;
    } else if let Some(r) = s.rest.as_ref().filter(|_| typed) {
        let prop = php_prop(&r.name);
        let (texts, ints) = typed_named_keys(cx, s);
        w.line("$rest = [];");
        w.line(&format!(
            "foreach (R::asPairs($map, {}) as [$k, $x]) {{",
            php_str(t)
        ));
        w.line(&format!(
            "    if (!R::isNamedKey($k, [{texts}], [{ints}])) {{"
        ));
        w.line(&format!(
            "        $rest[] = R::step(R::keyStep($k), static fn () => [R::otherKey(static fn () => {}, $x, {}), {}]);",
            from_raw(&r.key_ty, "$k", &format!("{t} key")),
            php_str(&format!("no other members ({t})")),
            from_raw(&r.val_ty, "$x", &format!("{t} value"))
        ));
        w.line("    }");
        w.line("}");
        args.push(format!("{prop}: $rest"));
    } else if let Some(r) = &s.rest {
        let prop = php_prop(&r.name);
        w.line(&format!("$named = [{}];", named_keys(s)));
        w.line("$rest = [];");
        w.line("foreach ($m as $k => $x) {");
        w.line("    if (!in_array((string) $k, $named, true)) {");
        w.line(&format!(
            "        $rest[(string) $k] = {};",
            step(
                "R::textStep((string) $k)",
                &from_raw(&r.val_ty, "$x", &format!("{t} value"))
            )
        ));
        w.line("    }");
        w.line("}");
        args.push(format!("{prop}: $rest"));
    }
    emit_new_self(w, &args);
    w.dedent();
    w.line("}");
}

/// Reads the entries no named member takes into `$rest0`, `$rest1`, …: each
/// into the first member with computed keys, in schema order, whose key type
/// it matches and that has room for it (dgtlrift/cddlc#136). One no member
/// takes is an error; each member's fewest entries are `validate`'s to check.
fn emit_routed_rests(w: &mut IndentWriter, cx: &Cx, s: &StructDef, t: &str) {
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    let (texts, ints) = typed_named_keys(cx, s);
    for i in 0..rests.len() {
        w.line(&format!("$rest{i} = [];"));
    }
    w.line("$order = [];");
    w.line(&format!(
        "foreach (R::asPairs($map, {}) as [$k, $x]) {{",
        php_str(t)
    ));
    w.indent();
    w.line(&format!(
        "if (R::isNamedKey($k, [{texts}], [{ints}])) {{ continue; }}"
    ));
    for (i, r) in rests.iter().enumerate() {
        match cddlc_ir::member_bounds(&r.occurrence).1 {
            Some(max) => w.line(&format!("if (count($rest{i}) < {max}) {{")),
            None => w.line("{"),
        }
        w.indent();
        w.line(&format!(
            "$key = R::tryKey(static fn () => {});",
            from_raw(&r.key_ty, "$k", &format!("{t} key"))
        ));
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: String = r
            .key_constraints
            .iter()
            .filter_map(|c| php_check(c, &Primitive::Tstr, "$key[0]"))
            .map(|c| format!(" && {c}"))
            .collect();
        w.line(&format!("if ($key !== null{key_ok}) {{"));
        w.indent();
        w.line(&format!(
            "$order[] = [{}, count($rest{i})];",
            php_str(&php_prop(&r.name))
        ));
        w.line(&format!(
            "$rest{i}[] = R::step(R::keyStep($k), static fn () => [$key[0], {}]);",
            from_raw(&r.val_ty, "$x", &format!("{t} value"))
        ));
        w.line("continue;");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }
    let expected = php_str(&format!("no other members ({t})"));
    w.line(&format!(
        "R::step(R::keyStep($k), static fn () => R::bad('', {expected}, $x, {expected}));"
    ));
    w.dedent();
    w.line("}");
}

/// `emit_new_self`, the value's other entries' wire order recorded beside it
/// (dgtlrift/cddlc#136).
fn emit_new_self_ordered(w: &mut IndentWriter, args: &[String]) {
    w.line("return R::validating($raw, static fn () => R::withWireOrder(self::validate(new self(");
    w.indent();
    for a in args {
        w.line(&format!("{a},"));
    }
    w.dedent();
    w.line(")), $order));");
}

/// `return self::validate(new self(...));` with named arguments.
/// A control the value breaks is reported at the item it was read from.
fn emit_new_self(w: &mut IndentWriter, args: &[String]) {
    if args.is_empty() {
        w.line("return R::validating($raw, static fn () => self::validate(new self()));");
        return;
    }
    w.line("return R::validating($raw, static fn () => self::validate(new self(");
    w.indent();
    for a in args {
        w.line(&format!("{a},"));
    }
    w.dedent();
    w.line(")));");
}

/// A record's `toRaw` / `fromRaw` (RFC 8610 §3.4): an array of the members'
/// values, in order. Optional members come last: those set are written up to
/// the first unset one, and one set after an unset one is an error.
fn emit_record_raw(w: &mut IndentWriter, s: &StructDef, t: &str) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_raw_matched(w, s, t);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_raw_repeated(w, s, ri, t);
        return;
    }
    w.line(&format!(
        "/** A {t} as an array item, its members in order. */"
    ));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.indent();
    w.line("$v = self::validate($v);");
    w.line("$a = [];");
    let mut gap = false;
    let mut first_optional = true;
    for f in &s.fields {
        let m = format!("$v->{}", php_prop(&f.name));
        let at = format!("{t}.{}", f.name);
        if f.occurrence.is_required() {
            w.line(&format!("$a[] = {};", to_raw(&f.ty, &m, &at)));
        } else {
            if !gap {
                w.line("$gap = false;");
                gap = true;
            }
            w.line(&format!("if ({m} !== null) {{"));
            w.indent();
            if !first_optional {
                w.line(&format!(
                    "if ($gap) {{ R::fail({}, 'set, but an optional member before it isn\\'t'); }}",
                    php_str(&at)
                ));
            }
            w.line(&format!("$a[] = {};", to_raw(&f.ty, &m, &at)));
            w.dedent();
            w.line("} else {");
            w.line("    $gap = true;");
            w.line("}");
            first_optional = false;
        }
    }
    w.line(&format!("return {};", tagged(s.tagged, "R::array($a)")));
    w.dedent();
    w.line("}");
    w.blank();

    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    let total = s.fields.len();
    w.line(&format!(
        "/** Reads a {t} from an array item, checking each member's kind and constraints. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$a = R::asArray({}, {});",
        untagged(s.tagged, t),
        php_str(t)
    ));
    w.line("$n = count($a);");
    let want = if required == total {
        required.to_string()
    } else {
        format!("{required} to {total}")
    };
    w.line(&format!(
        "if ($n < {required} || $n > {total}) {{ R::fail({}, 'expected {want} items, got ' . $n); }}",
        php_str(t)
    ));
    // One optional member before required ones: there when the array holds
    // every member; those after it move down one when it isn't
    // (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);
    let mut args = Vec::new();
    for (i, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        let (item, st) = match &before {
            Some(b) if b[i] > 0 => {
                let x = required + b[i];
                let idx = format!("$n >= {x} ? {i} : {i} - ({x} - $n)");
                (format!("$a[{idx}]"), format!("'[' . ({idx}) . ']'"))
            }
            _ => (format!("$a[{i}]"), php_str(&format!("[{i}]"))),
        };
        let expr = if f.occurrence.is_required() {
            step(&st, &from_raw(&f.ty, &item, &at))
        } else {
            let present = match &before {
                Some(b) => format!("$n > {}", required + b[i]),
                None => format!("$n > {i}"),
            };
            format!(
                "{present} ? {} : null",
                step(&st, &from_raw(&f.ty, &item, &at))
            )
        };
        args.push(format!("{}: {expr}", php_prop(&f.name)));
    }
    emit_new_self(w, &args);
    w.dedent();
    w.line("}");
}

/// A record matched by type (dgtlrift/cddlc#134): every present item, in
/// order; `R::match` says which items each member takes, an item fitting a
/// member when it reads as the member's type and meets its controls.
fn emit_record_raw_matched(w: &mut IndentWriter, s: &StructDef, t: &str) {
    w.line(&format!(
        "/** A {t} as an array item, its members in order. */"
    ));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.indent();
    w.line("$v = self::validate($v);");
    w.line("$a = [];");
    for f in &s.fields {
        let m = format!("$v->{}", php_prop(&f.name));
        let at = format!("{t}.{}", f.name);
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "foreach ({m} as $x) {{ $a[] = {}; }}",
                to_raw(&f.ty, "$x", &at)
            ));
        } else if f.occurrence.is_required() {
            w.line(&format!("$a[] = {};", to_raw(&f.ty, &m, &at)));
        } else {
            w.line(&format!(
                "if ({m} !== null) {{ $a[] = {}; }}",
                to_raw(&f.ty, &m, &at)
            ));
        }
    }
    w.line(&format!("return {};", tagged(s.tagged, "R::array($a)")));
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "/** Reads a {t} from an array item, checking each member's kind and constraints. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$a = R::asArray({}, {});",
        untagged(s.tagged, t),
        php_str(t)
    ));
    w.line("$fit = static function (int $m, int $i) use ($a): bool {");
    w.indent();
    w.line("try {");
    w.indent();
    w.line("switch ($m) {");
    w.indent();
    for (k, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        w.line(&format!("case {k}:"));
        w.indent();
        w.line(&format!("$x = {};", from_raw(&f.ty, "$a[$i]", &at)));
        emit_checks(w, &f.ty, &f.constraints, "$x", &at, "''");
        w.line("return true;");
        w.dedent();
    }
    w.line("default:");
    w.line("    return false;");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("} catch (Rt\\CddlException) {");
    w.line("    return false;");
    w.line("}");
    w.dedent();
    w.line("};");
    let bounds: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| match max {
            Some(m) => format!("[{min}, {m}]"),
            None => format!("[{min}, null]"),
        })
        .collect();
    w.line(&format!(
        "[$counts, $stuck] = R::match([{}], count($a), $fit);",
        bounds.join(", ")
    ));
    let need: u64 = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|b| b.0)
        .sum();
    w.line("if ($counts === null) {");
    w.indent();
    w.line("if ($stuck >= count($a)) {");
    w.line(&format!(
        "    R::fail({}, 'expected at least {need} items, got ' . count($a));",
        php_str(t)
    ));
    w.line("}");
    w.line(&format!(
        "R::step('[' . $stuck . ']', static fn () => R::fail({}, 'an item no member takes'));",
        php_str(t)
    ));
    w.dedent();
    w.line("}");
    w.line("$pos = 0;");
    let mut args = Vec::new();
    for (k, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        let local = format!("$f{k}");
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "{local} = R::each(array_slice($a, $pos, $counts[{k}]), static fn (Rt\\Item $x) => {}, $pos);",
                from_raw(&f.ty, "$x", &at)
            ));
        } else {
            let read = step("'[' . $pos . ']'", &from_raw(&f.ty, "$a[$pos]", &at));
            if f.occurrence.is_required() {
                w.line(&format!("{local} = {read};"));
            } else {
                w.line(&format!("{local} = $counts[{k}] > 0 ? {read} : null;"));
            }
        }
        w.line(&format!("$pos += $counts[{k}];"));
        args.push(format!("{}: {local}", php_prop(&f.name)));
    }
    emit_new_self(w, &args);
    w.dedent();
    w.line("}");
}

/// A record with a repeated member (`[primary, * extension, payload]`): the
/// member's items go inline, and the array's length says how many there are
/// (dgtlrift/cddlc#134).
fn emit_record_raw_repeated(w: &mut IndentWriter, s: &StructDef, ri: usize, t: &str) {
    let fixed = s.fields.len() - 1;
    w.line(&format!(
        "/** A {t} as an array item, its members in order. */"
    ));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.indent();
    w.line("$v = self::validate($v);");
    w.line("$a = [];");
    for f in &s.fields {
        let m = format!("$v->{}", php_prop(&f.name));
        let at = format!("{t}.{}", f.name);
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "foreach ({m} as $x) {{ $a[] = {}; }}",
                to_raw(&f.ty, "$x", &at)
            ));
        } else {
            w.line(&format!("$a[] = {};", to_raw(&f.ty, &m, &at)));
        }
    }
    w.line(&format!("return {};", tagged(s.tagged, "R::array($a)")));
    w.dedent();
    w.line("}");
    w.blank();

    let rf = &s.fields[ri];
    w.line(&format!(
        "/** Reads a {t} from an array item, checking each member's kind and constraints. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$a = R::asArray({}, {});",
        untagged(s.tagged, t),
        php_str(t)
    ));
    w.line(&format!(
        "if (count($a) < {fixed}) {{ R::fail({}, 'expected at least {fixed} items, got ' . count($a)); }}",
        php_str(t)
    ));
    w.line(&format!("$reps = count($a) - {fixed};"));
    emit_repeat_check(w, &rf.occurrence, "$reps", &format!("{t}.{}", rf.name));
    let mut args = Vec::new();
    for (i, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        let expr = if f.occurrence.is_repeated() {
            format!(
                "R::each(array_slice($a, {i}, $reps), static fn (Rt\\Item $x) => {}, {i})",
                from_raw(&f.ty, "$x", &at)
            )
        } else if i < ri {
            step(
                &php_str(&format!("[{i}]")),
                &from_raw(&f.ty, &format!("$a[{i}]"), &at),
            )
        } else {
            step(
                &format!("'[' . ({} + $reps) . ']'", i - 1),
                &from_raw(&f.ty, &format!("$a[{} + $reps]", i - 1), &at),
            )
        };
        args.push(format!("{}: {expr}", php_prop(&f.name)));
    }
    emit_new_self(w, &args);
    w.dedent();
    w.line("}");
}

// ── Enum ──────────────────────────────────────────────────────────────────────

/// The integer literal of an integer variant (the `2` in `1 / 2 / 3`).
pub fn int_literal(v: &EnumVariant) -> Option<i128> {
    match &v.ty {
        TypeRef::Primitive(Primitive::Uint | Primitive::Int) => {
            v.constraints.iter().find_map(|c| match c {
                Constraint::Eq(LiteralValue::Uint(n)) => Some(*n as i128),
                Constraint::Eq(LiteralValue::Int(n)) => Some(*n as i128),
                _ => None,
            })
        }
        _ => None,
    }
}

/// Whether a variant carries a value (not a text, nil or integer literal).
pub fn has_payload(v: &EnumVariant) -> bool {
    if int_literal(v).is_some() {
        return false;
    }
    match &v.ty {
        TypeRef::Primitive(Primitive::Tstr) => !v
            .constraints
            .iter()
            .any(|c| matches!(c, Constraint::Eq(LiteralValue::Text(_)))),
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined) => false,
        TypeRef::Primitive(_) | TypeRef::Named(_) => true,
        TypeRef::Tagged(..) | TypeRef::Choice(_) => false,
    }
}

/// Whether a variant is `null` / `nil` (or `undefined`).
fn is_nil(v: &EnumVariant) -> bool {
    matches!(
        &v.ty,
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
    )
}

/// Whether a variant is a text literal.
fn is_text_literal(v: &EnumVariant) -> bool {
    !has_payload(v) && int_literal(v).is_none() && !is_nil(v)
}

/// How a choice is held in PHP.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EnumForm {
    /// Only text literals: `enum T: string`.
    Text,
    /// Only integer literals within PHP's int: `enum T: int`.
    Int,
    /// Anything else: a final class with `kind` and `value`.
    Class,
}

fn enum_form(e: &EnumDef) -> EnumForm {
    if e.variants.is_empty() {
        return EnumForm::Class;
    }
    if e.variants.iter().all(is_text_literal) {
        return EnumForm::Text;
    }
    if e.variants
        .iter()
        .all(|v| int_literal(v).is_some_and(|n| n >= i64::MIN as i128 && n <= i64::MAX as i128))
    {
        return EnumForm::Int;
    }
    EnumForm::Class
}

/// What a choice expects, for a decode error: `one of circle / color`.
fn choice_text(e: &EnumDef) -> String {
    format!(
        "one of {}",
        e.variants
            .iter()
            .map(cddlc_codegen::cddl_variant_text)
            .collect::<Vec<_>>()
            .join(" / ")
    )
}

/// A variant's `kind`: its PascalCase name.
pub fn php_variant_kind(name: &str) -> String {
    to_pascal_case(name)
}

fn emit_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    match enum_form(e) {
        EnumForm::Text | EnumForm::Int => emit_backed_enum(w, cx, e),
        EnumForm::Class => emit_class_enum(w, cx, e),
    }
}

/// A choice of only text, or only integer, literals: a backed enum.
fn emit_backed_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    let t = php_class(&e.name);
    let form = enum_form(e);
    doc(
        w,
        e.doc.as_deref(),
        &format!("One of the {} values.", e.name),
        e.deprecated,
    );
    let backing = if form == EnumForm::Text {
        "string"
    } else {
        "int"
    };
    w.line(&format!("enum {t}: {backing}"));
    w.line("{");
    w.indent();
    for v in &e.variants {
        let value = match form {
            EnumForm::Text => php_str(&cddlc_codegen::enum_variant_text(v)),
            _ => php_int(int_literal(v).unwrap_or(0)),
        };
        w.line(&format!("case {} = {value};", php_case(&v.name)));
    }
    w.blank();
    w.line("/** Checks the value is a case of this enum; throws Rt\\CddlException if not. */");
    w.line("public static function validate(mixed $v): self");
    w.line("{");
    w.line(&format!(
        "    return R::wantObject($v, self::class, {});",
        php_str(&t)
    ));
    w.line("}");
    w.blank();
    w.line(&format!("/** A {t} as an item: its literal. */"));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    let item = if form == EnumForm::Text {
        "R::text(self::validate($v)->value)"
    } else {
        "R::int(self::validate($v)->value)"
    };
    w.line(&format!("    return {};", tagged(e.tagged, item)));
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {t} from an item; throws Rt\\CddlException when it's none of the values. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line(&format!("$item = {};", untagged(e.tagged, &t)));
    let read = if form == EnumForm::Text {
        "$item->k === 'text' ? self::tryFrom($item->v) : null".to_owned()
    } else {
        "$item->k === 'nint' || ($item->k === 'uint' && $item->v >= 0) ? self::tryFrom($item->v) : null"
            .to_owned()
    };
    w.line(&format!(
        "return ({read}) ?? R::noVariant({}, {}, $item);",
        php_str(&t),
        php_str(&choice_text(e))
    ));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, "self");
    w.dedent();
    w.line("}");
}

/// Any other choice: a final class with the variant's `kind` and its `value`,
/// made by a static constructor per variant (`Shape::circle($c)`).
fn emit_class_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    let t = php_class(&e.name);
    let at = php_str(&t);
    doc(
        w,
        e.doc.as_deref(),
        &format!(
            "One of the {} variants: its `kind`, and its `value` if it has one.",
            e.name
        ),
        e.deprecated,
    );
    w.line(&format!("final class {t}"));
    w.line("{");
    w.indent();
    w.line("private function __construct(");
    w.line("    public readonly string $kind,");
    w.line("    public readonly mixed $value = null,");
    w.line(") {");
    w.line("}");
    for v in &e.variants {
        let k = php_variant_kind(&v.name);
        let method = php_variant_method(&v.name);
        w.blank();
        if has_payload(v) {
            let ty = cx.php_type(&v.ty);
            w.line(&format!("/** The {k} variant, holding a value. */"));
            w.line(&format!(
                "public static function {method}({ty} $value): self"
            ));
            w.line("{");
            w.line(&format!("    return new self({}, $value);", php_str(&k)));
            w.line("}");
        } else {
            w.line(&format!("/** The {k} variant. */"));
            w.line(&format!("public static function {method}(): self"));
            w.line("{");
            w.line(&format!("    return new self({});", php_str(&k)));
            w.line("}");
        }
    }
    w.blank();

    // validate
    w.line(
        "/** Checks the variant's kind and value; throws Rt\\CddlException if they don't fit. */",
    );
    w.line("public static function validate(mixed $v): self");
    w.line("{");
    w.indent();
    w.line(&format!("$v = R::wantObject($v, self::class, {at});"));
    w.line("switch ($v->kind) {");
    w.indent();
    for v in &e.variants {
        let k = php_variant_kind(&v.name);
        w.line(&format!("case {}:", php_str(&k)));
        w.indent();
        if has_payload(v) {
            w.line(&format!(
                "{};",
                to_raw(&v.ty, "$v->value", &format!("{t}.{k}"))
            ));
        }
        w.line("return $v;");
        w.dedent();
    }
    w.dedent();
    w.line("}");
    w.line(&format!("R::fail({at}, 'unknown kind ' . $v->kind);"));
    w.dedent();
    w.line("}");
    w.blank();

    // toRaw
    w.line(&format!(
        "/** A {t} as an item: the variant's literal or value. */"
    ));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.indent();
    w.line("$v = self::validate($v);");
    w.line("$raw = match ($v->kind) {");
    w.indent();
    for v in &e.variants {
        let k = php_variant_kind(&v.name);
        let raw = if let Some(n) = int_literal(v) {
            format!("R::int({})", php_int(n))
        } else if has_payload(v) {
            to_raw(&v.ty, "$v->value", &format!("{t}.{k}"))
        } else if is_nil(v) {
            // `null` is CBOR / JSON null, not text (dgtlrift/cddlc#147).
            "R::null()".to_owned()
        } else {
            format!("R::text({})", php_str(&cddlc_codegen::enum_variant_text(v)))
        };
        w.line(&format!("{} => {raw},", php_str(&k)));
    }
    w.line(&format!(
        "default => R::fail({at}, 'unknown kind ' . $v->kind),"
    ));
    w.dedent();
    w.line("};");
    w.line(&format!("return {};", tagged(e.tagged, "$raw")));
    w.dedent();
    w.line("}");
    w.blank();

    // fromRaw: literals first, then the variant whose kind the item has, then
    // each named alternative in turn.
    w.line(&format!(
        "/** Reads a {t} from an item: literals first, then by the item's kind. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line(&format!("$item = {};", untagged(e.tagged, &t)));
    let payload = |f: &dyn Fn(&Primitive) -> bool| {
        e.variants
            .iter()
            .find(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p)))
    };
    let ctor = |v: &EnumVariant, arg: Option<&str>| {
        format!(
            "self::{}({})",
            php_variant_method(&v.name),
            arg.unwrap_or("")
        )
    };
    let text_lits: Vec<&EnumVariant> = e.variants.iter().filter(|v| is_text_literal(v)).collect();
    if let Some(v) = e.variants.iter().find(|v| is_nil(v)) {
        w.line(&format!(
            "if ($item->k === 'null') {{ return {}; }}",
            ctor(v, None)
        ));
    }
    let tstr = payload(&|p| matches!(p, Primitive::Tstr));
    let uint = payload(&|p| matches!(p, Primitive::Uint));
    let int = payload(&|p| matches!(p, Primitive::Int));
    let float = payload(&|p| is_float(p));
    let boolean = payload(&|p| matches!(p, Primitive::Bool));
    let any_bytes = payload(&|p| matches!(p, Primitive::Bstr));
    // An `any` variant takes what the others don't (dgtlrift/cddlc#178).
    let any_item = payload(&|p| matches!(p, Primitive::Any));
    let bytes = any_bytes.filter(|_| !cx.json());
    // JSON writes bytes as base64url text: read them from text, unless a tstr
    // variant takes any text (the two can't be told apart).
    let json_bytes = any_bytes.filter(|_| cx.json() && tstr.is_none());
    // A named variant before the first one a branch takes is tried first: an
    // earlier one that takes the item is the one it decodes as (RFC 9393's
    // `$role /= tag-creator ... /= int / text`: 1 is `tag-creator`,
    // dgtlrift/cddlc#444).
    let probe_before = |w: &mut IndentWriter, takes: &dyn Fn(&EnumVariant) -> bool| {
        for v in e
            .variants
            .iter()
            .take_while(|v| !takes(v))
            .filter(|v| has_payload(v) && matches!(&v.ty, TypeRef::Named(_)))
        {
            w.line("try {");
            w.line(&format!(
                "    return {};",
                ctor(v, Some(&from_raw(&v.ty, "$item", &t)))
            ));
            w.line("} catch (Rt\\CddlException) {");
            w.line("}");
        }
    };
    let prim = |v: &EnumVariant, f: &dyn Fn(&Primitive) -> bool| {
        has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p))
    };
    let takes_text = |v: &EnumVariant| {
        is_text_literal(v)
            || prim(v, &|p| matches!(p, Primitive::Tstr))
            || (cx.json() && prim(v, &|p| matches!(p, Primitive::Bstr)))
    };
    let takes_uint = |v: &EnumVariant| {
        int_literal(v).is_some_and(|n| n >= 0)
            || prim(v, &|p| matches!(p, Primitive::Uint) || is_float(p))
            || (prim(v, &|p| matches!(p, Primitive::Int)) && !negative_only(&v.constraints))
    };
    let takes_nint = |v: &EnumVariant| {
        int_literal(v).is_some_and(|n| n < 0)
            || prim(v, &|p| matches!(p, Primitive::Int) || is_float(p))
    };
    if !text_lits.is_empty() || tstr.is_some() || json_bytes.is_some() {
        w.line("if ($item->k === 'text') {");
        w.indent();
        probe_before(w, &takes_text);
        for v in &text_lits {
            w.line(&format!(
                "if ($item->v === {}) {{ return {}; }}",
                php_str(&cddlc_codegen::enum_variant_text(v)),
                ctor(v, None)
            ));
        }
        if let Some(v) = tstr {
            w.line(&format!("return {};", ctor(v, Some("$item->v"))));
        } else if let Some(v) = json_bytes {
            w.line("try {");
            w.line(&format!(
                "    return {};",
                ctor(v, Some(&format!("R::asBytes($item, {at})")))
            ));
            w.line("} catch (Rt\\CddlException) {");
            w.line("}");
        }
        w.dedent();
        w.line("}");
    }
    let pos_lits: Vec<(&EnumVariant, i128)> = e
        .variants
        .iter()
        .filter_map(|v| int_literal(v).map(|n| (v, n)))
        .filter(|(_, n)| *n >= 0)
        .collect();
    let neg_lits: Vec<(&EnumVariant, i128)> = e
        .variants
        .iter()
        .filter_map(|v| int_literal(v).map(|n| (v, n)))
        .filter(|(_, n)| *n < 0)
        .collect();
    if !pos_lits.is_empty() || uint.is_some() || int.is_some() || float.is_some() {
        w.line("if ($item->k === 'uint') {");
        w.indent();
        probe_before(w, &takes_uint);
        for (v, n) in &pos_lits {
            w.line(&format!(
                "if ($item->v === {}) {{ return {}; }}",
                php_int(*n),
                ctor(v, None)
            ));
        }
        // A `nint` alternative takes no unsigned integer (dgtlrift/cddlc#136).
        if let Some(v) = uint {
            w.line(&format!("return {};", ctor(v, Some("$item->v"))));
        } else if let Some(v) = int.filter(|v| !negative_only(&v.constraints)) {
            w.line(&format!(
                "if ($item->v >= 0) {{ return {}; }}",
                ctor(v, Some("$item->v"))
            ));
        } else if let Some(v) = float {
            w.line(&format!(
                "return {};",
                ctor(v, Some(&format!("R::asFloat($item, {at})")))
            ));
        }
        w.dedent();
        w.line("}");
    }
    if !neg_lits.is_empty() || int.is_some() || float.is_some() {
        w.line("if ($item->k === 'nint') {");
        w.indent();
        probe_before(w, &takes_nint);
        for (v, n) in &neg_lits {
            w.line(&format!(
                "if ($item->v === {}) {{ return {}; }}",
                php_int(*n),
                ctor(v, None)
            ));
        }
        if let Some(v) = int {
            w.line(&format!("return {};", ctor(v, Some("$item->v"))));
        } else if let Some(v) = float {
            w.line(&format!("return {};", ctor(v, Some("(float) $item->v"))));
        }
        w.dedent();
        w.line("}");
    }
    if let Some(v) = float {
        w.line(&format!(
            "if ($item->k === 'float') {{ return {}; }}",
            ctor(v, Some("$item->v"))
        ));
    }
    if let Some(v) = boolean {
        w.line(&format!(
            "if ($item->k === 'bool') {{ return {}; }}",
            ctor(v, Some("$item->v"))
        ));
    }
    if let Some(v) = bytes {
        w.line(&format!(
            "if ($item->k === 'bytes') {{ return {}; }}",
            ctor(v, Some("$item->v"))
        ));
    }
    // Each named alternative in turn; why each didn't decode goes in the
    // error (dgtlrift/cddlc#164).
    let named: Vec<&EnumVariant> = e
        .variants
        .iter()
        .filter(|v| has_payload(v) && matches!(&v.ty, TypeRef::Named(_)))
        .collect();
    if !named.is_empty() && any_item.is_none() {
        w.line("$attempts = [];");
    }
    for v in &named {
        w.line("try {");
        w.line(&format!(
            "    return {};",
            ctor(v, Some(&from_raw(&v.ty, "$item", &t)))
        ));
        if any_item.is_none() {
            w.line("} catch (Rt\\CddlException $e) {");
            w.line(&format!(
                "    $attempts[] = {} . ': ' . $e->getMessage();",
                php_str(&cddlc_codegen::cddl_variant_text(v))
            ));
        } else {
            w.line("} catch (Rt\\CddlException) {");
        }
        w.line("}");
    }
    match any_item {
        Some(v) => w.line(&format!("return {};", ctor(v, Some("$item")))),
        None => w.line(&format!(
            "R::noVariant({at}, {}, $item{});",
            php_str(&choice_text(e)),
            if named.is_empty() { "" } else { ", $attempts" }
        )),
    }
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, "self");
    w.dedent();
    w.line("}");
}

// ── Array ─────────────────────────────────────────────────────────────────────

fn emit_array(w: &mut IndentWriter, cx: &Cx, a: &ArrayDef) {
    let t = php_class(&a.name);
    doc(
        w,
        a.doc.as_deref(),
        &format!("The {} array: a list of its items.", a.name),
        a.deprecated,
    );
    w.line(&format!("final class {t}"));
    w.line("{");
    w.indent();
    w.line(&format!(
        "/** @param list<{}> $items */",
        cx.php_type(&a.element)
    ));
    w.line("public function __construct(");
    w.line("    public array $items = [],");
    w.line(") {");
    w.line("}");
    w.blank();
    w.line("/** Checks the items are a list, within the array's bounds; throws Rt\\CddlException if not. */");
    w.line("public static function validate(mixed $v): self");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$v = R::wantObject($v, self::class, {});",
        php_str(&t)
    ));
    w.line(&format!("R::wantList($v->items, {});", php_str(&t)));
    emit_repeat_check(w, &a.occurrence, "count($v->items)", &t);
    w.line("return $v;");
    w.dedent();
    w.line("}");
    w.blank();

    // A repeated group: each record's members, inline (dgtlrift/cddlc#90).
    let flat = match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => match cx.module.get(n) {
            Some(TypeDef::Struct(r)) => Some(r.fields.len()),
            _ => None,
        },
        _ => None,
    };
    let at = format!("{t} item");
    w.line(&format!("/** A {t} as an array item. */"));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.indent();
    w.line("$v = self::validate($v);");
    w.line("$items = [];");
    if flat.is_some() {
        w.line("foreach ($v->items as $x) {");
        w.line(&format!(
            "    array_push($items, ...R::asArray({}, {}));",
            to_raw(&a.element, "$x", &at),
            php_str(&t)
        ));
        w.line("}");
    } else {
        w.line(&format!(
            "foreach ($v->items as $x) {{ $items[] = {}; }}",
            to_raw(&a.element, "$x", &at)
        ));
    }
    w.line(&format!("return {};", tagged(a.tagged, "R::array($items)")));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {t} from an array item, checking each item's kind. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$all = R::asArray({}, {});",
        untagged(a.tagged, &t),
        php_str(&t)
    ));
    w.line("$items = [];");
    if let Some(n) = flat {
        w.line(&format!(
            "if (count($all) % {n} !== 0) {{ R::fail({}, 'a partial group'); }}",
            php_str(&t)
        ));
        w.line(&format!("foreach (array_chunk($all, {n}) as $j => $g) {{"));
        w.line(&format!(
            "    $items[] = R::inGroup($j * {n}, static fn () => {});",
            from_raw(&a.element, "R::array($g)", &at)
        ));
        w.line("}");
    } else {
        w.line(&format!(
            "$items = R::each($all, static fn (Rt\\Item $x) => {});",
            from_raw(&a.element, "$x", &at)
        ));
    }
    w.line("return R::validating($raw, static fn () => self::validate(new self($items)));");
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, "self");
    w.dedent();
    w.line("}");
}

// ── Table ─────────────────────────────────────────────────────────────────────

/// Whether a table's entries are a list of `[key, value]` pairs: its keys
/// aren't plainly integers or plainly strings (`int / tstr`, a struct), which
/// a PHP array's keys can't hold apart (it makes the text `"1"` the int `1`).
fn table_as_pairs(cx: &Cx, m: &MapDef) -> bool {
    !matches!(cx.php_type(&m.key_ty).as_str(), "int" | "string")
}

/// A table (`{ * tstr => uint }`): a PHP array from key to value, or a list of
/// `[key, value]` pairs when its keys aren't plainly integers or strings.
/// Written in the array's order (key order for dCBOR; dgtlrift/cddlc#82).
fn emit_table(w: &mut IndentWriter, cx: &Cx, m: &MapDef) {
    let t = php_class(&m.name);
    let key_php = cx.php_type(&m.key_ty);
    let val_php = cx.php_type(&m.val_ty);
    let pairs = table_as_pairs(cx, m);
    doc(
        w,
        m.doc.as_deref(),
        &if pairs {
            format!("The {} table: a list of [key, value] pairs.", m.name)
        } else {
            format!("The {} table: a PHP array from key to value.", m.name)
        },
        m.deprecated,
    );
    w.line(&format!("final class {t}"));
    w.line("{");
    w.indent();
    if pairs {
        w.line(&format!(
            "/** @param list<array{{0: {key_php}, 1: {val_php}}}> $entries */"
        ));
    } else {
        w.line(&format!(
            "/** @param array<{key_php}, {val_php}> $entries */"
        ));
    }
    w.line("public function __construct(");
    w.line("    public array $entries = [],");
    w.line(") {");
    w.line("}");
    w.blank();
    w.line("/** Checks the entries' shape, within the table's bounds; throws Rt\\CddlException if not. */");
    w.line("public static function validate(mixed $v): self");
    w.line("{");
    w.indent();
    w.line(&format!(
        "$v = R::wantObject($v, self::class, {});",
        php_str(&t)
    ));
    if pairs {
        w.line(&format!("R::wantList($v->entries, {});", php_str(&t)));
        w.line("foreach ($v->entries as $e) {");
        w.line(&format!(
            "    if (!is_array($e) || !array_is_list($e) || count($e) !== 2) {{ R::fail({}, 'an entry must be [key, value]'); }}",
            php_str(&t)
        ));
        w.line("}");
    } else {
        w.line(&format!("R::wantArray($v->entries, {});", php_str(&t)));
    }
    emit_repeat_check(w, &m.occurrence, "count($v->entries)", &t);
    w.line("return $v;");
    w.dedent();
    w.line("}");
    w.blank();
    let key_at = format!("{t} key");
    let val_at = format!("{t} value");
    w.line(&format!("/** A {t} as a map item. */"));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.indent();
    w.line("$v = self::validate($v);");
    w.line("$pairs = [];");
    if pairs {
        // A map's keys are distinct.
        w.line("$seen = [];");
        w.line("foreach ($v->entries as [$k, $x]) {");
        w.indent();
        w.line(&format!("$key = {};", to_raw(&m.key_ty, "$k", &key_at)));
        w.line("$kb = R::keyBytes($key);");
        w.line(&format!(
            "if (isset($seen[$kb])) {{ R::fail({}, 'duplicate key'); }}",
            php_str(&t)
        ));
        w.line("$seen[$kb] = true;");
        w.line(&format!(
            "$pairs[] = [$key, {}];",
            to_raw(&m.val_ty, "$x", &val_at)
        ));
        w.dedent();
        w.line("}");
    } else {
        // PHP turns a numeric string key into an int: a text key is cast back.
        let key_cast = if key_php == "string" {
            "(string) $k"
        } else {
            "$k"
        };
        w.line("foreach ($v->entries as $k => $x) {");
        w.line(&format!(
            "    $pairs[] = [{}, {}];",
            to_raw(&m.key_ty, key_cast, &key_at),
            to_raw(&m.val_ty, "$x", &val_at)
        ));
        w.line("}");
    }
    if cx.opts.dcbor {
        w.line("$pairs = R::sortPairs($pairs);");
    }
    w.line(&format!("return {};", tagged(m.tagged, "R::map($pairs)")));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {t} from a map item, checking each entry's kinds. */"
    ));
    w.line("public static function fromRaw(Rt\\Item $raw): self");
    w.line("{");
    w.indent();
    w.line("$entries = [];");
    if pairs {
        w.line("$seen = [];");
    }
    w.line(&format!(
        "foreach (R::asPairs({}, {}) as [$k, $x]) {{",
        untagged(m.tagged, &t),
        php_str(&t)
    ));
    w.indent();
    if pairs {
        w.line("$kb = R::keyBytes($k);");
        w.line(&format!(
            "if (isset($seen[$kb])) {{ R::fail({}, 'duplicate key'); }}",
            php_str(&t)
        ));
        w.line("$seen[$kb] = true;");
        w.line(&format!(
            "$entries[] = {};",
            step(
                "R::keyStep($k)",
                &format!(
                    "[{}, {}]",
                    from_raw(&m.key_ty, "$k", &key_at),
                    from_raw(&m.val_ty, "$x", &val_at)
                )
            )
        ));
    } else {
        w.line(&format!(
            "$key = {};",
            step(
                "R::keyStep($k)",
                &key_from_raw(cx, &m.key_ty, "$k", &key_at)
            )
        ));
        w.line(&format!(
            "if (array_key_exists($key, $entries)) {{ R::fail({}, 'duplicate key ' . $key); }}",
            php_str(&t)
        ));
        w.line(&format!(
            "$entries[$key] = {};",
            step("R::keyStep($k)", &from_raw(&m.val_ty, "$x", &val_at))
        ));
    }
    w.dedent();
    w.line("}");
    w.line("return R::validating($raw, static fn () => self::validate(new self($entries)));");
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, "self");
    w.dedent();
    w.line("}");
}

// ── Alias ─────────────────────────────────────────────────────────────────────

fn emit_alias(w: &mut IndentWriter, cx: &Cx, a: &AliasDef) {
    let t = php_class(&a.name);
    let ty = cx.php_type(&a.ty);
    doc(
        w,
        a.doc.as_deref(),
        &format!(
            "A {} value: a plain PHP {ty}; this class checks, encodes and decodes it.",
            a.name
        ),
        a.deprecated,
    );
    w.line(&format!("final class {t}"));
    w.line("{");
    w.indent();
    w.line("/** Checks the value's type and CDDL constraints; throws Rt\\CddlException if one fails. */");
    w.line(&format!("public static function validate(mixed $v): {ty}"));
    w.line("{");
    w.indent();
    // The value's PHP type is checked by encoding it.
    w.line(&format!("{};", to_raw(&a.ty, "$v", &t)));
    emit_checks(w, &a.ty, &a.constraints, "$v", &t, "''");
    w.line("return $v;");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("/** A {t} as an item. */"));
    w.line("public static function toRaw(mixed $v): Rt\\Item");
    w.line("{");
    w.line(&format!(
        "    return {};",
        tagged(a.tagged, &to_raw(&a.ty, "self::validate($v)", &t))
    ));
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {t} from an item, checking its kind and constraints. */"
    ));
    w.line(&format!(
        "public static function fromRaw(Rt\\Item $raw): {ty}"
    ));
    w.line("{");
    w.line(&format!(
        "    return R::validating($raw, static fn () => self::validate({}));",
        from_raw(&a.ty, &untagged(a.tagged, &t), &t)
    ));
    w.line("}");
    emit_encode_decode(w, cx, &t, &ty);
    w.dedent();
    w.line("}");
}

// ── Tests ─────────────────────────────────────────────────────────────────────

fn emit_tests(cx: &Cx) -> String {
    let mut w = IndentWriter::new(4);
    let mut s = String::from("<?php\n\n");
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(&format!(
        "// Roundtrip tests: composer install, then vendor/bin/phpunit.\n\ndeclare(strict_types=1);\n\nnamespace {ns}\\Tests;\n\nuse PHPUnit\\Framework\\TestCase;\nuse {ns}\\Runtime as Rt;\n\n",
        ns = cx.ns
    ));
    w.line("final class RoundtripTest extends TestCase");
    w.line("{");
    w.indent();
    let mut used = std::collections::HashSet::new();
    let mut first = true;
    for (_, def) in &cx.module.types {
        let tests: Vec<(String, Vec<String>)> = match def {
            TypeDef::Struct(st) => struct_tests(cx, st),
            TypeDef::Enum(e) => enum_tests(cx, e),
            TypeDef::Alias(a) => alias_tests(cx, a),
            TypeDef::Array(a) => array_tests(cx, a),
            TypeDef::Map(m) => table_tests(cx, m),
        };
        let t = php_class(def.name());
        for (name, body) in tests {
            let mut method = format!("test{}{}", t.trim_end_matches('_'), to_pascal_case(&name));
            while !used.insert(method.clone()) {
                method.push('_');
            }
            if !first {
                w.blank();
            }
            first = false;
            w.line(&format!("public function {method}(): void"));
            w.line("{");
            w.indent();
            for l in body {
                w.line(&l);
            }
            w.dedent();
            w.line("}");
        }
    }
    if first {
        w.line("public function testNothingToTest(): void");
        w.line("{");
        w.line("    $this->addToAssertionCount(1);");
        w.line("}");
    }
    w.dedent();
    w.line("}");
    s.push_str(&w.finish());
    s
}

/// The fully qualified class of a type, for the tests.
fn fq(cx: &Cx, name: &str) -> String {
    format!("\\{}\\{}", cx.ns, php_class(name))
}

fn roundtrip(cx: &Cx, name: &str, value: &str) -> Vec<String> {
    let c = fq(cx, name);
    vec![
        format!("$original = {value};"),
        format!("$this->assertEquals($original, {c}::decode({c}::encode($original)));"),
    ]
}

/// A roundtrip that compares the items written, maps' entries in key order:
/// the value may decode as another value of the same items (an earlier choice
/// alternative that takes it, its members in that one's order, or a JSON text
/// key that was an integer).
fn roundtrip_encoded(cx: &Cx, name: &str, value: &str) -> Vec<String> {
    let c = fq(cx, name);
    vec![
        format!("$original = {value};"),
        format!("$data = {c}::encode($original);"),
        format!("$back = {c}::encode({c}::decode($data));"),
        "$this->assertSame(Rt\\R::encode(Rt\\R::canonical(Rt\\R::decode($data))), Rt\\R::encode(Rt\\R::canonical(Rt\\R::decode($back))));".into(),
    ]
}

fn struct_tests(cx: &Cx, s: &StructDef) -> Vec<(String, Vec<String>)> {
    let c = fq(cx, &s.name);
    let mut out = vec![
        (
            "roundtrips default values".into(),
            roundtrip(cx, &s.name, &php_struct_value(cx, s, false, 0)),
        ),
        (
            "roundtrips explicit values".into(),
            roundtrip(cx, &s.name, &php_struct_value(cx, s, true, 0)),
        ),
    ];
    // Decoding keeps the order the other entries came in (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() {
        out.push((
            "keeps its other entries' wire order".into(),
            vec![
                format!("$original = {};", php_struct_value(cx, s, true, 0)),
                format!("$decoded = {c}::decode({c}::encode($original));"),
                "$this->assertEquals($original->others(), $decoded->others());".into(),
                "$this->assertCount(count($decoded->others()), $decoded->otherOrder());".into(),
            ],
        ));
    }
    if s.tagged.is_some() && !cx.json() {
        out.push((
            "encodes its CBOR tag".into(),
            vec![
                format!(
                    "$data = {c}::encode({});",
                    php_struct_value(cx, s, false, 0)
                ),
                "$this->assertSame(6, ord($data[0]) >> 5); // CBOR major type 6: tag".into(),
            ],
        ));
    }
    out
}

fn enum_tests(cx: &Cx, e: &EnumDef) -> Vec<(String, Vec<String>)> {
    let c = fq(cx, &e.name);
    let takes_text = e
        .variants
        .iter()
        .any(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)));
    let mut out = Vec::new();
    for v in &e.variants {
        // In JSON a byte string is text, which a tstr variant reads first.
        if cx.json()
            && takes_text
            && has_payload(v)
            && matches!(base_primitive(&v.ty), Some(Primitive::Bstr))
        {
            continue;
        }
        // A value of one alternative may decode as an earlier one that takes
        // it too (two maps whose members overlap; dgtlrift/cddlc#192): the
        // encoding is what must survive.
        let body = if enum_form(e) == EnumForm::Class {
            roundtrip_encoded(cx, &e.name, &php_variant_value(cx, e, v, 0))
        } else {
            roundtrip(cx, &e.name, &php_variant_value(cx, e, v, 0))
        };
        out.push((
            format!("roundtrips the {} variant", php_variant_kind(&v.name)),
            body,
        ));
    }
    let lits: Vec<i128> = e.variants.iter().filter_map(int_literal).collect();
    let takes_number = e.variants.iter().any(|v| {
        has_payload(v)
            && matches!(&v.ty,
        TypeRef::Primitive(p) if matches!(p, Primitive::Uint | Primitive::Int) || is_float(p))
    });
    let takes_any = e
        .variants
        .iter()
        .any(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(Primitive::Any)));
    if !lits.is_empty() && !takes_number && !takes_any && e.tagged.is_none() {
        if let Some(other) = (0i128..24).find(|k| !lits.contains(k)) {
            // A CBOR unsigned integer below 24 is the one byte itself.
            let data = if cx.json() {
                php_str(&other.to_string())
            } else {
                format!("chr({other})")
            };
            out.push((
                "rejects an integer no variant names".into(),
                vec![
                    "$this->expectException(Rt\\CddlException::class);".into(),
                    format!("{c}::decode({data});"),
                ],
            ));
        }
    }
    out
}

fn alias_tests(cx: &Cx, a: &AliasDef) -> Vec<(String, Vec<String>)> {
    let c = fq(cx, &a.name);
    let mut out = vec![(
        "roundtrips a valid value".into(),
        roundtrip(
            cx,
            &a.name,
            &php_value(cx, &a.ty, &Occurrence::Required, &a.constraints, false, 1),
        ),
    )];
    if let Some(bad) = php_invalid_value(&a.constraints, &a.ty) {
        out.push((
            "rejects a value outside its constraints".into(),
            vec![
                "$this->expectException(Rt\\CddlException::class);".into(),
                format!("{c}::encode({bad});"),
            ],
        ));
    }
    out
}

fn array_tests(cx: &Cx, a: &ArrayDef) -> Vec<(String, Vec<String>)> {
    let c = fq(cx, &a.name);
    let (min, max) = cddlc_codegen::repeat_bounds(&a.occurrence);
    let item = php_value(cx, &a.element, &Occurrence::Required, &[], true, 1);
    let n = (min as usize)
        .max(2)
        .min(max.map_or(usize::MAX, |m| m as usize));
    let items = vec![item; n].join(", ");
    let mut out = Vec::new();
    if min == 0 {
        out.push((
            "roundtrips an empty array".into(),
            roundtrip(cx, &a.name, &format!("new {c}([])")),
        ));
    }
    out.push((
        "roundtrips items".into(),
        roundtrip(cx, &a.name, &format!("new {c}([{items}])")),
    ));
    out
}

fn table_tests(cx: &Cx, m: &MapDef) -> Vec<(String, Vec<String>)> {
    let c = fq(cx, &m.name);
    let mut out = Vec::new();
    if cddlc_codegen::repeat_bounds(&m.occurrence).0 == 0 {
        out.push((
            "roundtrips an empty table".into(),
            roundtrip(cx, &m.name, &format!("new {c}([])")),
        ));
    }
    let value = php_table_value(cx, m, true, 1);
    out.push((
        "roundtrips entries".into(),
        if cx.json() && table_as_pairs(cx, m) {
            roundtrip_encoded(cx, &m.name, &value)
        } else {
            roundtrip(cx, &m.name, &value)
        },
    ));
    out
}

/// A table with one entry.
fn php_table_value(cx: &Cx, m: &MapDef, explicit: bool, depth: usize) -> String {
    let c = fq(cx, &m.name);
    // Empty where its entry would stop the nesting (dgtlrift/cddlc#245).
    if depth >= MAX_FIXTURE_DEPTH && cddlc_codegen::repeat_bounds(&m.occurrence).0 == 0 {
        return format!("new {c}([])");
    }
    let key = php_value(
        cx,
        &m.key_ty,
        &Occurrence::Required,
        &[],
        explicit,
        depth + 1,
    );
    let val = php_value(
        cx,
        &m.val_ty,
        &Occurrence::Required,
        &[],
        explicit,
        depth + 1,
    );
    if table_as_pairs(cx, m) {
        format!("new {c}([[{key}, {val}]])")
    } else {
        format!("new {c}([{key} => {val}])")
    }
}

// ── Test values ───────────────────────────────────────────────────────────────

/// Nesting depth past which a named type's test value is not built further.
const MAX_FIXTURE_DEPTH: usize = 4;

fn php_struct_value(cx: &Cx, s: &StructDef, explicit: bool, depth: usize) -> String {
    let mut args: Vec<String> = s
        .fields
        .iter()
        .filter_map(|f| {
            let v = php_value(
                cx,
                &f.ty,
                &f.occurrence,
                &f.constraints,
                explicit,
                depth + 1,
            );
            (v != "null").then(|| format!("{}: {v}", php_prop(&f.name)))
        })
        .collect();
    // One other entry when explicit or when the map needs one; with several
    // members with computed keys, each gets the entries it needs, with keys
    // the members before it don't take (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() {
        for (n, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            let min = cddlc_ir::member_bounds(&r.occurrence).0 as usize;
            let count = if n == 0 && explicit { min.max(1) } else { min };
            let entries: Vec<String> = (0..count)
                .filter_map(|j| {
                    let base = 1000 + 100 * n + j;
                    let k = match &r.key_ty {
                        TypeRef::Primitive(Primitive::Tstr) => {
                            php_str(&cddlc_codegen::rest_text_key(s, n, j))
                        }
                        _ if rest_text(cx, r) => php_str(&format!("other-key-{n}-{j}")),
                        TypeRef::Primitive(Primitive::Uint) => base.to_string(),
                        TypeRef::Primitive(Primitive::Int) => format!("-{base}"),
                        TypeRef::Choice(cs) if choice_takes_text(cs) => {
                            php_str(&format!("other-key-{n}-{j}"))
                        }
                        _ if n == 0 && j == 0 => php_value(
                            cx,
                            &r.key_ty,
                            &Occurrence::Required,
                            &[],
                            explicit,
                            depth + 1,
                        ),
                        _ => return None,
                    };
                    let v = php_value(
                        cx,
                        &r.val_ty,
                        &Occurrence::Required,
                        &[],
                        explicit,
                        depth + 1,
                    );
                    Some(format!("[{k}, {v}]"))
                })
                .collect();
            if !entries.is_empty() {
                args.push(format!("{}: [{}]", php_prop(&r.name), entries.join(", ")));
            }
        }
    } else if let Some(r) = &s.rest {
        if explicit || matches!(r.occurrence, Occurrence::OneOrMore { .. }) {
            let v = php_value(
                cx,
                &r.val_ty,
                &Occurrence::Required,
                &[],
                explicit,
                depth + 1,
            );
            if rest_text(cx, r) {
                args.push(format!("{}: ['other-key' => {v}]", php_prop(&r.name)));
            } else {
                // A [key, value] pair, the key of its own type (dgtlrift/cddlc#181).
                let k = match &r.key_ty {
                    TypeRef::Choice(cs) if choice_takes_text(cs) => php_str("other-key"),
                    _ => php_value(
                        cx,
                        &r.key_ty,
                        &Occurrence::Required,
                        &[],
                        explicit,
                        depth + 1,
                    ),
                };
                args.push(format!("{}: [[{k}, {v}]]", php_prop(&r.name)));
            }
        }
    }
    format!("new {}({})", fq(cx, &s.name), args.join(", "))
}

/// Whether an integer's constraints leave it only negative values: `nint`.
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { min: None, max: Some(m), .. } if *m < 0))
}

fn php_variant_value(cx: &Cx, e: &EnumDef, v: &EnumVariant, depth: usize) -> String {
    let c = fq(cx, &e.name);
    match enum_form(e) {
        EnumForm::Text | EnumForm::Int => format!("{c}::{}", php_case(&v.name)),
        EnumForm::Class => {
            let m = php_variant_method(&v.name);
            if !has_payload(v) {
                return format!("{c}::{m}()");
            }
            format!(
                "{c}::{m}({})",
                php_value(
                    cx,
                    &v.ty,
                    &Occurrence::Required,
                    &[],
                    depth <= MAX_FIXTURE_DEPTH,
                    depth + 1
                )
            )
        }
    }
}

/// A valid test value: the literal a type is pinned to, a value inside its
/// constraints, or a default or explicit value.
fn php_value(
    cx: &Cx,
    ty: &TypeRef,
    occ: &Occurrence,
    constraints: &[Constraint],
    explicit: bool,
    depth: usize,
) -> String {
    match occ {
        Occurrence::Optional if !explicit => return "null".into(),
        // As many items as the member needs (`+`: one, `2*3`: two).
        o if o.is_repeated() => {
            let min = cddlc_codegen::repeat_bounds(o).0;
            if min == 0 {
                return "[]".into();
            }
            let item = php_value(cx, ty, &Occurrence::Required, constraints, explicit, depth);
            let items: Vec<String> = (0..min).map(|_| item.clone()).collect();
            return format!("[{}]", items.join(", "));
        }
        _ => {}
    }
    if let Some(p) = base_primitive(ty) {
        if let Some(l) = constraints.iter().find_map(|c| match c {
            Constraint::Eq(v) if literal_fits(v, p) => php_literal(v, p),
            _ => None,
        }) {
            return l;
        }
        for c in constraints {
            match (c, p) {
                // `.bits`: every allowed bit set (dgtlrift/cddlc#107).
                (Constraint::Bits(b), Primitive::Uint) => {
                    return php_int(cddlc_codegen::bits_mask_u64(b) as i128)
                }
                (Constraint::Bits(b), Primitive::Bstr) => {
                    return php_bytes(&cddlc_codegen::bits_mask_bytes(b))
                }
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Bstr,
                ) => return format!("str_repeat(\"\\0\", {n})"),
                _ => {}
            }
        }
        // A range's bound, a text's `.size` or `.regexp`.
        if let Some(v) = cddlc_codegen::constrained_sample(p, constraints) {
            return match v {
                cddlc_codegen::SampleValue::Uint(n) => php_int(n as i128),
                cddlc_codegen::SampleValue::Int(n) => php_int(n as i128),
                cddlc_codegen::SampleValue::Float(f) => php_float(f),
                cddlc_codegen::SampleValue::Text(t) => php_str(&t),
            };
        }
    }
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => (if explicit { "42" } else { "0" }).into(),
            Primitive::Int => (if explicit { "-1" } else { "0" }).into(),
            Primitive::Bool => explicit.to_string(),
            // 1.5 is exact as a float16 and float32, so it reads back unchanged.
            Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
                (if explicit { "1.5" } else { "0.0" }).into()
            }
            Primitive::Tstr => (if explicit { "'hello'" } else { "''" }).into(),
            Primitive::Bstr => (if explicit { "\"\\x01\\x02\"" } else { "''" }).into(),
            // An item that isn't a byte string, `[1, "a"]` (dgtlrift/cddlc#178), or null.
            Primitive::Any => (if explicit {
                "new Rt\\Item('array', [new Rt\\Item('uint', 1), new Rt\\Item('text', 'a')])"
            } else {
                "new Rt\\Item('null')"
            })
            .into(),
            Primitive::Null | Primitive::Undefined => "Rt\\Nil::Null".into(),
        },
        TypeRef::Tagged(_, inner) => php_value(
            cx,
            inner,
            &Occurrence::Required,
            constraints,
            explicit,
            depth,
        ),
        // A choice's first alternative that isn't null.
        TypeRef::Choice(cs) => match or_null(cs).or(cs.first()) {
            Some(first) => php_value(cx, first, &Occurrence::Required, &[], explicit, depth),
            None => "Rt\\Nil::Null".into(),
        },
        TypeRef::Named(n) => {
            let c = fq(cx, n);
            match cx.module.get(n) {
                // Where the nesting stops, an array or table is empty, not
                // null: a required one must be there (dgtlrift/cddlc#245).
                Some(TypeDef::Array(a))
                    if depth > MAX_FIXTURE_DEPTH
                        && cddlc_codegen::repeat_bounds(&a.occurrence).0 == 0 =>
                {
                    format!("new {c}([])")
                }
                Some(TypeDef::Map(m))
                    if depth > MAX_FIXTURE_DEPTH
                        && cddlc_codegen::repeat_bounds(&m.occurrence).0 == 0 =>
                {
                    format!("new {c}([])")
                }
                // An enum takes a variant that doesn't nest, if it has one
                // (`link = next / null`; dgtlrift/cddlc#224).
                Some(TypeDef::Enum(e)) if depth >= MAX_FIXTURE_DEPTH => e
                    .variants
                    .iter()
                    .find(|v| !matches!(v.ty, TypeRef::Named(_)))
                    .or(e.variants.first())
                    .map(|v| php_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| "null".into()),
                _ if depth > MAX_FIXTURE_DEPTH * 12 => "null".into(),
                // Past the nesting limit, only what's required: a required
                // member must be there.
                Some(TypeDef::Struct(s)) => {
                    php_struct_value(cx, s, explicit && depth <= MAX_FIXTURE_DEPTH, depth)
                }
                Some(TypeDef::Alias(a)) => php_value(
                    cx,
                    &a.ty,
                    &Occurrence::Required,
                    &a.constraints,
                    explicit,
                    depth + 1,
                ),
                Some(TypeDef::Enum(e)) => e
                    .variants
                    .first()
                    .map(|v| php_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| "null".into()),
                Some(TypeDef::Array(a)) => {
                    let min = cddlc_codegen::repeat_bounds(&a.occurrence).0;
                    if min == 0 {
                        format!("new {c}([])")
                    } else {
                        let item = php_value(
                            cx,
                            &a.element,
                            &Occurrence::Required,
                            &[],
                            explicit,
                            depth + 1,
                        );
                        format!("new {c}([{}])", vec![item; min as usize].join(", "))
                    }
                }
                Some(TypeDef::Map(m)) => php_table_value(cx, m, explicit, depth),
                None => "null".into(),
            }
        }
    }
}

/// A value just outside an alias's constraints, if there is a simple one.
fn php_invalid_value(constraints: &[Constraint], ty: &TypeRef) -> Option<String> {
    let p = base_primitive(ty)?;
    for c in constraints {
        match (c, p) {
            (Constraint::SizeExact(n), Primitive::Tstr) => {
                return Some(format!("str_repeat('a', {})", n + 1))
            }
            (Constraint::SizeExact(n), Primitive::Bstr) => {
                return Some(format!("str_repeat(\"\\0\", {})", n + 1))
            }
            (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Int) if *lo > i64::MIN => {
                return Some(php_int(*lo as i128 - 1))
            }
            (Constraint::ValueRangeUint { min: Some(lo), .. }, Primitive::Uint) if *lo > 0 => {
                return Some(php_int(*lo as i128 - 1))
            }
            (Constraint::ValueRangeUint { max: Some(hi), .. }, Primitive::Uint)
                if *hi < u64::MAX =>
            {
                return Some(php_int(*hi as i128 + 1))
            }
            // `.bits`: the lowest bit it doesn't allow.
            (Constraint::Bits(b), Primitive::Uint | Primitive::Bstr) => {
                let Some(bad) = (0u64..64).find(|n| !b.contains(n)) else {
                    continue;
                };
                if *p == Primitive::Uint {
                    return Some(php_int((1u64 << bad) as i128));
                }
                let mut bytes = vec![0u8; bad as usize / 8 + 1];
                bytes[bad as usize / 8] = 1 << (bad % 8);
                return Some(php_bytes(&bytes));
            }
            _ => {}
        }
    }
    None
}
