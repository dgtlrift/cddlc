//! Swift backend for cddlc: Swift 5.9 or later, with no dependencies (not
//! even Foundation).
//!
//! Emits a SwiftPM package:
//!   <module>-cbor/
//!     Package.swift
//!     Sources/<Module>/<Type>.swift      ← one type per CDDL type
//!     Sources/<Module>/CddlRuntime.swift ← the item model, the checks and a
//!                                          CBOR (or JSON) codec
//!     Sources/<Module>/CddlRegexps.swift ← each `.regexp`'s table, if any
//!     Tests/<Module>Tests/RoundtripTests.swift
//!
//! Every type `T` has static `T.validate(_:)`, `T.toItem(_:)` /
//! `T.fromItem(_:)` (to and from `CddlItem`, which keeps text and bytes, and
//! integers and floats, apart) and `T.encode(_:)` / `T.decode(_:)`. A map or
//! record is a struct; a choice of text or of integer literals is an enum with
//! raw values; any other choice is an enum with associated values; an array or
//! table is a struct holding a Swift array; an alias is a `typealias`, with
//! its functions on `TCodec`.

use cddlc_codegen::{
    to_pascal_case, Backend, CodegenError, CodegenOptions, CodegenOutput, GeneratedFile,
    IndentWriter,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldDef, FieldKey, IrModule,
    LiteralValue, MapDef, Occurrence, Primitive, StructDef, StructEncoding, TypeDef, TypeRef,
};
use std::collections::{HashMap, HashSet};

/// The runtime every package has; one of the codecs follows it.
pub const RUNTIME_COMMON: &str = include_str!("runtime/common.swift");
pub const RUNTIME_CBOR: &str = include_str!("runtime/cbor.swift");
pub const RUNTIME_JSON: &str = include_str!("runtime/json.swift");

pub struct SwiftBackend;

impl Backend for SwiftBackend {
    fn language_name(&self) -> &str {
        "Swift"
    }
    fn file_extension(&self) -> &str {
        "swift"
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
        cddlc_codegen::check_rest_keys(module, opts, "Swift", true)?;
        cddlc_codegen::check_several_rests(module, "Swift", opts)?;
        let name = module.name.as_str();
        let dir = format!("{name}-{}", if opts.is_json() { "json" } else { "cbor" });
        let target = swift_module(name, opts.namespace.as_deref());
        let cx = Cx {
            module,
            opts,
            names: type_names(module, &target),
            target: target.clone(),
            regexps: cddlc_codegen::module_regexps(module)
                .into_iter()
                .map(|(n, p, _)| (p, n))
                .collect(),
        };
        let src = format!("{dir}/Sources/{target}");
        let mut files = vec![
            GeneratedFile {
                path: format!("{dir}/Package.swift"),
                content: emit_package(&cx, &dir, &target),
            },
            GeneratedFile {
                path: format!("{src}/CddlRuntime.swift"),
                content: format!(
                    "{}{}\n{}",
                    file_head(&cx),
                    RUNTIME_COMMON,
                    if cx.json() {
                        RUNTIME_JSON
                    } else {
                        RUNTIME_CBOR
                    }
                ),
            },
        ];
        if !cx.regexps.is_empty() {
            files.push(GeneratedFile {
                path: format!("{src}/CddlRegexps.swift"),
                content: file_head(&cx) + &emit_regexps(module),
            });
        }
        for (_, def) in &module.types {
            let mut w = IndentWriter::new(4);
            match def {
                TypeDef::Struct(s) => emit_struct(&mut w, &cx, s),
                TypeDef::Enum(e) => emit_enum(&mut w, &cx, e),
                TypeDef::Array(a) => emit_array(&mut w, &cx, a),
                TypeDef::Map(m) => emit_table(&mut w, &cx, m),
                TypeDef::Alias(a) => emit_alias(&mut w, &cx, a),
            }
            files.push(GeneratedFile {
                path: format!("{src}/{}.swift", cx.type_name(def.name())),
                content: file_head(&cx) + &w.finish(),
            });
        }
        files.push(GeneratedFile {
            path: format!("{dir}/Tests/{target}Tests/RoundtripTests.swift"),
            content: emit_tests(&cx, &target),
        });
        Ok(CodegenOutput { files })
    }
}

struct Cx<'a> {
    module: &'a IrModule,
    opts: &'a CodegenOptions,
    /// Each type's Swift name, by CDDL name.
    names: HashMap<String, String>,
    /// The package's module.
    target: String,
    /// Each checked `.regexp`'s table name, by pattern.
    regexps: HashMap<String, String>,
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

    fn type_name(&self, name: &str) -> String {
        self.names
            .get(name)
            .cloned()
            .unwrap_or_else(|| type_base(name))
    }

    /// A type's name qualified by the module, as the tests name it: XCTest
    /// imports Foundation, whose `Bundle` or `Port` would make a type of the
    /// same name ambiguous.
    fn qtype(&self, name: &str) -> String {
        format!("{}.{}", self.target, self.type_name(name))
    }

    fn qcodec(&self, name: &str) -> String {
        format!("{}.{}", self.target, self.codec(name))
    }

    /// The type holding a type's functions: an alias's `TCodec`, else the type.
    fn codec(&self, name: &str) -> String {
        let t = self.type_name(name);
        if matches!(self.module.get(name), Some(TypeDef::Alias(_))) {
            format!("{t}Codec")
        } else {
            t
        }
    }

    /// The Swift type a value of `ty` has.
    fn swift_type(&self, ty: &TypeRef) -> String {
        match ty {
            TypeRef::Primitive(p) => primitive_type(p).into(),
            TypeRef::Tagged(_, inner) => self.swift_type(inner),
            TypeRef::Named(n) => match self.module.get(n) {
                Some(_) => self.type_name(n),
                None => "CddlItem".into(),
            },
            TypeRef::Choice(cs) => match or_null(cs) {
                Some(a) => format!("{}?", self.swift_type(a)),
                None => "CddlItem".into(),
            },
        }
    }

    /// A member's type: optional when it may be absent, an array when repeated.
    fn member_type(&self, ty: &TypeRef, occ: &Occurrence) -> String {
        let t = self.swift_type(ty);
        if occ.is_repeated() {
            format!("[{t}]")
        } else if matches!(occ, Occurrence::Optional) {
            format!("{t}?")
        } else {
            t
        }
    }

    /// Whether a value of `ty` may be null: an optional member of it that's
    /// there with the value null keeps it.
    fn may_be_null(&self, ty: &TypeRef) -> bool {
        self.may_be_null_at(ty, 0)
    }

    fn may_be_null_at(&self, ty: &TypeRef, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match ty {
            // A `CddlItem` (`any`, an inline choice of types) holds null itself.
            TypeRef::Primitive(p) => {
                matches!(p, Primitive::Null | Primitive::Undefined | Primitive::Any)
            }
            TypeRef::Tagged(_, inner) => self.may_be_null_at(inner, depth + 1),
            TypeRef::Choice(_) => true,
            TypeRef::Named(n) => match self.module.get(n) {
                Some(TypeDef::Alias(a)) => self.may_be_null_at(&a.ty, depth + 1),
                Some(TypeDef::Enum(e)) => e.variants.iter().any(is_nil),
                _ => false,
            },
        }
    }

    fn get_named(&self, ty: &TypeRef) -> Option<&TypeDef> {
        match ty {
            TypeRef::Named(n) => self.module.get(n),
            TypeRef::Tagged(_, inner) => self.get_named(inner),
            _ => None,
        }
    }
}

fn primitive_type(p: &Primitive) -> &'static str {
    match p {
        Primitive::Uint => "UInt64",
        Primitive::Int => "Int64",
        Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => "Double",
        Primitive::Bool => "Bool",
        Primitive::Tstr => "String",
        Primitive::Bstr => "[UInt8]",
        Primitive::Any => "CddlItem",
        Primitive::Null | Primitive::Undefined => "CddlNull",
    }
}

// ── Names ─────────────────────────────────────────────────────────────────────

/// Swift's keywords, which can't name a member or a case without backticks.
const SWIFT_KEYWORDS: &[&str] = &[
    "Any",
    "Protocol",
    "Self",
    "Type",
    "actor",
    "any",
    "as",
    "associatedtype",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "default",
    "defer",
    "deinit",
    "do",
    "else",
    "enum",
    "extension",
    "fallthrough",
    "false",
    "fileprivate",
    "for",
    "func",
    "guard",
    "if",
    "import",
    "in",
    "init",
    "inout",
    "internal",
    "is",
    "let",
    "nil",
    "open",
    "operator",
    "precedencegroup",
    "private",
    "protocol",
    "public",
    "repeat",
    "rethrows",
    "return",
    "self",
    "some",
    "static",
    "struct",
    "subscript",
    "super",
    "switch",
    "throw",
    "throws",
    "true",
    "try",
    "typealias",
    "var",
    "where",
    "while",
];

/// Names a type can't take (compared in lowercase: macOS's file system
/// ignores case): Swift's keywords, the standard library's types the
/// generated code uses, XCTest's, and the runtime's.
const TYPE_RESERVED: &[&str] = &[
    "any",
    "anyhashable",
    "anyobject",
    "array",
    "bool",
    "character",
    "codable",
    "collection",
    "comparable",
    "customstringconvertible",
    "dictionary",
    "double",
    "equatable",
    "error",
    "float",
    "float16",
    "float32",
    "float64",
    "hashable",
    "hasher",
    "int",
    "int16",
    "int32",
    "int64",
    "int8",
    "never",
    "optional",
    "protocol",
    "range",
    "result",
    "roundtriptests",
    "self",
    "sendable",
    "sequence",
    "set",
    "string",
    "substring",
    "type",
    "uint",
    "uint16",
    "uint32",
    "uint64",
    "uint8",
    "unicode",
    "void",
    "xctest",
    "xctestcase",
    "cddl",
    "cddlbox",
    "cddlentry",
    "cddlerror",
    "cddlitem",
    "cddlmembers",
    "cddlnull",
    "cddlpair",
    "cddlregexp",
    "cddlregexps",
    "cddlruntime",
];

/// Each of the module's types' Swift name, by CDDL name: unique in any case
/// (`eid` and the socket `$eid` would both be `Eid`), and with an alias's
/// `TCodec` unique too. A second type with the same name gets a number, as
/// does one named like the module (`target`), which `Module.Type` couldn't
/// name.
pub fn type_names(module: &IrModule, target: &str) -> HashMap<String, String> {
    let mut used = HashSet::new();
    used.insert(target.to_lowercase());
    let mut names = HashMap::new();
    for (_, def) in &module.types {
        let base = type_base(def.name());
        let alias = matches!(def, TypeDef::Alias(_));
        let mut c = base.clone();
        let mut i = 2;
        while used.contains(&c.to_lowercase())
            || (alias && used.contains(&format!("{c}codec").to_lowercase()))
        {
            c = format!("{base}{i}");
            i += 1;
        }
        used.insert(c.to_lowercase());
        if alias {
            used.insert(format!("{c}codec").to_lowercase());
        }
        names.insert(def.name().to_string(), c);
    }
    names
}

fn type_base(name: &str) -> String {
    let mut s = to_pascal_case(name);
    if let Some(rest) = s.strip_prefix('_') {
        if rest.starts_with(|c: char| c.is_ascii_digit()) {
            s = format!("T{rest}");
        }
    }
    s.retain(|c| c.is_ascii_alphanumeric() || c == '_');
    if s.is_empty() {
        s = "Type".into();
    }
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, 'T');
    }
    let lower = s.to_lowercase();
    if TYPE_RESERVED.contains(&lower.as_str())
        || SWIFT_KEYWORDS.iter().any(|k| k.to_lowercase() == lower)
    {
        s.push('_');
    }
    s
}

/// Foundation's types an app (and XCTest) imports, which a module can't be
/// named like: `Data.Reading` would look in Foundation's `Data`.
const FOUNDATION_TYPES: &[&str] = &[
    "affinetransform",
    "bundle",
    "calendar",
    "characterset",
    "data",
    "date",
    "decimal",
    "expression",
    "filehandle",
    "filemanager",
    "formatter",
    "host",
    "indexpath",
    "indexset",
    "locale",
    "measurement",
    "notification",
    "operation",
    "pipe",
    "port",
    "predicate",
    "process",
    "progress",
    "scanner",
    "stream",
    "thread",
    "timer",
    "timezone",
    "unit",
    "url",
    "uuid",
];

/// The package's module: `--namespace` (`acme.iot` → `AcmeIot`), else the
/// module name in PascalCase; `Schema` after a keyword, a standard-library
/// type or a Foundation one (`any` → `AnySchema`, `data` → `DataSchema`).
pub fn swift_module(module: &str, namespace: Option<&str>) -> String {
    let s: String = namespace
        .unwrap_or(module)
        .split(['.', '\\', '/'])
        .filter(|p| !p.is_empty())
        .map(type_base)
        .map(|p| p.trim_end_matches('_').to_owned())
        .collect();
    let lower = s.to_lowercase();
    if s.is_empty() {
        "Schema".into()
    } else if TYPE_RESERVED.contains(&lower.as_str())
        || FOUNDATION_TYPES.contains(&lower.as_str())
        || SWIFT_KEYWORDS.iter().any(|k| k.to_lowercase() == lower)
    {
        // A module named `Any` can't be imported.
        format!("{s}Schema")
    } else {
        s
    }
}

/// A member's property: lowerCamelCase, a leading digit after an `m`
/// (`"2nd"` is `m2nd`), and a keyword with a `_` after it.
pub fn swift_prop(name: &str) -> String {
    let pascal = to_pascal_case(name);
    let pascal = match pascal.strip_prefix('_') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => format!("m{rest}"),
        _ => pascal,
    };
    let pascal: String = pascal
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let mut chars = pascal.chars();
    let s = match chars.next() {
        None => "value".to_owned(),
        Some(f) if f.is_ascii_digit() => format!("m{pascal}"),
        Some(f) => f.to_lowercase().collect::<String>() + chars.as_str(),
    };
    if SWIFT_KEYWORDS.contains(&s.as_str()) || s == "hashValue" || s == "_" {
        format!("{s}_")
    } else {
        s
    }
}

/// The static members every type has: a case with one of these names gets a
/// `_` after it.
const TYPE_MEMBERS: &[&str] = &[
    "validate",
    "toItem",
    "fromItem",
    "encode",
    "decode",
    "allCases",
    "rawValue",
    "hashValue",
    "init",
];

/// A choice's case name: lowerCamelCase, and a keyword or a type member with
/// a `_` after it.
pub fn swift_case(name: &str) -> String {
    let p = swift_prop(name);
    if TYPE_MEMBERS.contains(&p.as_str()) {
        format!("{p}_")
    } else {
        p
    }
}

/// Each variant's case name, unique within the choice.
pub fn case_names(e: &EnumDef) -> Vec<String> {
    let mut used = HashSet::new();
    e.variants
        .iter()
        .map(|v| {
            let base = swift_case(&v.name);
            let mut c = base.clone();
            let mut i = 2;
            while !used.insert(c.clone()) {
                c = format!("{base}{i}");
                i += 1;
            }
            c
        })
        .collect()
}

/// Each member's property, unique within the struct, and its other entries'
/// property, if it has them.
pub fn prop_names(s: &StructDef) -> (Vec<String>, Vec<String>) {
    let mut used = HashSet::new();
    let mut uniq = |base: String| {
        let mut c = base.clone();
        let mut i = 2;
        while !used.insert(c.clone()) {
            c = format!("{base}{i}");
            i += 1;
        }
        c
    };
    let fields = s.fields.iter().map(|f| uniq(swift_prop(&f.name))).collect();
    // Each member with computed keys (dgtlrift/cddlc#136).
    let rest = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| uniq(swift_prop(&r.name)))
        .collect();
    (fields, rest)
}

/// A Swift string literal.
pub fn swift_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A `[UInt8]` literal.
pub fn swift_bytes(b: &[u8]) -> String {
    format!(
        "[{}]",
        b.iter()
            .map(|x| format!("0x{x:02x}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

pub fn swift_float(f: f64) -> String {
    if f.is_nan() {
        return "Double.nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "Double.infinity".into()
        } else {
            "-Double.infinity".into()
        };
    }
    let s = format!("{f:?}");
    if s.contains(['.', 'e', 'E']) {
        s
    } else {
        format!("{s}.0")
    }
}

pub fn swift_int(n: i128) -> String {
    if n == i64::MIN as i128 {
        "Int64.min".into()
    } else {
        n.to_string()
    }
}

/// The Swift type a value of `ty` has, through aliases and tags, when it's a
/// primitive's (`UInt64`, `String`, ...): what a test can compare it with a
/// literal as. `None` for any other type.
pub fn primitive_value_type(module: &IrModule, ty: &TypeRef) -> Option<&'static str> {
    let mut ty = ty;
    for _ in 0..16 {
        match ty {
            TypeRef::Primitive(p) => return Some(primitive_type(p)),
            TypeRef::Tagged(_, inner) => ty = inner,
            TypeRef::Named(n) => match module.get(n) {
                Some(TypeDef::Alias(a)) => ty = &a.ty,
                _ => return None,
            },
            TypeRef::Choice(_) => return None,
        }
    }
    None
}

/// How code outside the package names each type, by CDDL name: its value
/// type and the type holding its functions (`TCodec` for an alias), both
/// qualified by the module (`Iot.Reading`).
pub fn qualified_names(module: &IrModule, target: &str) -> HashMap<String, (String, String)> {
    type_names(module, target)
        .into_iter()
        .map(|(cddl, t)| {
            let codec = if matches!(module.get(&cddl), Some(TypeDef::Alias(_))) {
                format!("{target}.{t}Codec")
            } else {
                format!("{target}.{t}")
            };
            (cddl, (format!("{target}.{t}"), codec))
        })
        .collect()
}

// ── Files ─────────────────────────────────────────────────────────────────────

/// The start of a source file: the header and the format.
fn file_head(cx: &Cx) -> String {
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(&format!(
        "// Format: {}; Swift 5.9+\n",
        if cx.json() {
            "JSON (RFC 8259)"
        } else {
            "CBOR (RFC 8949)"
        }
    ));
    if cx.opts.dcbor {
        s.push_str("// Encoding: deterministic (dCBOR)\n");
    }
    s.push('\n');
    s
}

fn emit_package(cx: &Cx, dir: &str, target: &str) -> String {
    // The tools version must be the first line.
    let mut s = String::from("// swift-tools-version:5.9\n");
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(&format!(
        r#"
import PackageDescription

let package = Package(
    name: {name},
    products: [
        .library(name: {target}, targets: [{target}]),
    ],
    targets: [
        .target(name: {target}, path: "Sources/{t}"),
        .testTarget(name: {tests}, dependencies: [{target}], path: "Tests/{t}Tests"),
    ]
)
"#,
        name = swift_str(dir),
        target = swift_str(target),
        t = target,
        tests = swift_str(&format!("{target}Tests")),
    ));
    s
}

/// Each `.regexp` the module checks, as a table (the one `cddlc validate`'s
/// engine builds), matched over the text's UTF-8 bytes.
fn emit_regexps(module: &IrModule) -> String {
    let mut w = IndentWriter::new(4);
    w.line("/// Each `.regexp` the types check: whether all of a text matches.");
    w.line("enum CddlRegexps {");
    w.indent();
    for (name, pattern, d) in cddlc_codegen::module_regexps(module) {
        w.line(&format!("/// {}", pattern.replace(['\n', '\r'], " ")));
        let cls: String = d.class.iter().map(|b| format!("{b:02x}")).collect();
        let trans: String = d.trans.iter().map(|t| format!("{t:04x}")).collect();
        let acc: String = d
            .accept
            .iter()
            .map(|&a| if a { '1' } else { '0' })
            .collect();
        w.line(&format!(
            "static let {name} = CddlRegexp(k: {}, cls: \"{cls}\", trans: \"{trans}\", accept: \"{acc}\")",
            d.classes
        ));
    }
    w.dedent();
    w.line("}");
    w.finish()
}

fn doc(w: &mut IndentWriter, d: Option<&str>, fallback: &str, deprecated: bool) {
    match d {
        Some(text) if !text.trim().is_empty() => {
            for l in text.lines() {
                if l.trim().is_empty() {
                    w.line("///");
                } else {
                    w.line(&format!("/// {l}"));
                }
            }
        }
        _ => w.line(&format!("/// {fallback}")),
    }
    if deprecated {
        w.line("///");
        w.line("/// - Note: Deprecated in the schema.");
    }
}

// ── Expressions ───────────────────────────────────────────────────────────────

/// A Swift expression, and whether it throws: a statement holding one that
/// does starts with `try`, which covers the whole expression.
#[derive(Clone)]
struct E {
    s: String,
    t: bool,
}

impl E {
    fn n(s: impl Into<String>) -> E {
        E {
            s: s.into(),
            t: false,
        }
    }
    fn t(s: impl Into<String>) -> E {
        E {
            s: s.into(),
            t: true,
        }
    }
    /// The expression with `try` in front when it throws.
    fn tr(&self) -> String {
        if self.t {
            format!("try {}", self.s)
        } else {
            self.s.clone()
        }
    }
    /// A closure returning it.
    fn closure(&self) -> String {
        format!("{{ {} }}", self.tr())
    }
}

/// A statement: `try` in front when it throws.
fn stmt(t: bool, s: &str) -> String {
    if t {
        format!("try {s}")
    } else {
        s.to_owned()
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

/// The other alternative of a choice of one type and `null`.
fn or_null(cs: &[TypeRef]) -> Option<&TypeRef> {
    let is_null = |t: &TypeRef| matches!(t, TypeRef::Primitive(Primitive::Null));
    match cs {
        [a, b] if is_null(b) && !is_null(a) => Some(a),
        [a, b] if is_null(a) && !is_null(b) => Some(b),
        _ => None,
    }
}

/// The item of the Swift value `x` of type `ty`.
fn to_item(cx: &Cx, ty: &TypeRef, x: &str, at: &str) -> E {
    let at_lit = swift_str(at);
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => E::n(format!("Cddl.uint({x})")),
            Primitive::Int => E::n(format!("Cddl.int({x})")),
            Primitive::Float16 => E::t(format!("Cddl.f16({x}, {at_lit})")),
            Primitive::Float32 => E::n(format!("Cddl.f32({x})")),
            Primitive::Float64 | Primitive::Float => E::n(format!("Cddl.f64({x})")),
            Primitive::Bool => E::n(format!("Cddl.bool({x})")),
            Primitive::Tstr => E::n(format!("Cddl.text({x})")),
            Primitive::Bstr => E::n(format!("Cddl.bytes({x})")),
            Primitive::Any => E::n(x),
            Primitive::Null | Primitive::Undefined => E::n(format!("Cddl.null({x})")),
        },
        TypeRef::Named(n) if cx.module.get(n).is_some() => {
            E::t(format!("{}.toItem({x})", cx.codec(n)))
        }
        TypeRef::Named(_) => E::n(x),
        TypeRef::Tagged(tag, inner) => {
            let i = to_item(cx, inner, x, at);
            E {
                s: format!("Cddl.tag({}, {})", tag.0, i.s),
                t: i.t,
            }
        }
        TypeRef::Choice(cs) => match or_null(cs) {
            Some(a) => E::t(format!(
                "Cddl.nullable({x}, {})",
                to_item(cx, a, "$0", at).closure()
            )),
            None => E::n(x),
        },
    }
}

/// The Swift value of type `ty` read from the item `item`, its kind checked.
fn from_item(cx: &Cx, ty: &TypeRef, item: &E, at: &str) -> E {
    let at_lit = swift_str(at);
    match ty {
        TypeRef::Primitive(Primitive::Any) => item.clone(),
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
            E::t(format!("Cddl.{f}({}, {at_lit})", item.s))
        }
        TypeRef::Named(n) if cx.module.get(n).is_some() => {
            E::t(format!("{}.fromItem({})", cx.codec(n), item.s))
        }
        TypeRef::Named(_) => item.clone(),
        TypeRef::Tagged(tag, inner) => from_item(
            cx,
            inner,
            &E::t(format!("Cddl.untag({}, {}, {at_lit})", item.s, tag.0)),
            at,
        ),
        TypeRef::Choice(cs) => match or_null(cs) {
            Some(a) => E::t(format!(
                "Cddl.orNull({}, {})",
                item.s,
                from_item(cx, a, &E::n("$0"), at).closure()
            )),
            // A choice of primitives: the item, if it is one of their kinds
            // (dgtlrift/cddlc#505).
            None => match choice_kinds(cs) {
                Some(kinds) => {
                    let set: Vec<String> = kinds.iter().map(|k| format!("\"{k}\"")).collect();
                    E::t(format!(
                        "Cddl.ofKind({}, [{}], {}, {at_lit})",
                        item.s,
                        set.join(", "),
                        swift_str(&cddlc_codegen::cddl_type_text(ty))
                    ))
                }
                None => item.clone(),
            },
        },
    }
}

/// The item kinds a choice of primitives takes, or `None` when it takes
/// anything (`any`) or has another type.
fn choice_kinds(cs: &[TypeRef]) -> Option<std::collections::BTreeSet<&'static str>> {
    let mut kinds = std::collections::BTreeSet::new();
    for c in cs {
        match c {
            TypeRef::Primitive(p) => match p {
                Primitive::Any => return None,
                Primitive::Uint => {
                    kinds.insert("uint");
                }
                Primitive::Int => {
                    kinds.insert("uint");
                    kinds.insert("nint");
                }
                Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
                    kinds.insert("float");
                }
                Primitive::Bool => {
                    kinds.insert("bool");
                }
                Primitive::Tstr => {
                    kinds.insert("text");
                }
                Primitive::Bstr => {
                    kinds.insert("bytes");
                }
                Primitive::Null | Primitive::Undefined => {
                    kinds.insert("null");
                }
            },
            TypeRef::Choice(inner) => kinds.extend(choice_kinds(inner)?),
            _ => return None,
        }
    }
    Some(kinds)
}

/// A map key's item: text, or an integer.
fn key_item(key: &FieldKey) -> String {
    match key {
        FieldKey::Text(t) => format!("Cddl.text({})", swift_str(t)),
        FieldKey::Int(i) => format!("Cddl.int({i})"),
        FieldKey::Uint(u) => format!("Cddl.uint({u})"),
    }
}

/// A table key read from its item: an integer key type also takes its
/// decimal text (as JSON writes it).
fn key_from_item(cx: &Cx, ty: &TypeRef, item: &E, at: &str) -> E {
    let int_enum =
        matches!(cx.get_named(ty), Some(TypeDef::Enum(e)) if enum_form(e) == EnumForm::Int);
    match (base_primitive(ty), cx.swift_type(ty).as_str()) {
        (Some(Primitive::Uint), "UInt64") => {
            E::t(format!("Cddl.asUintKey({}, {})", item.s, swift_str(at)))
        }
        (Some(Primitive::Int), "Int64") => {
            E::t(format!("Cddl.asIntKey({}, {})", item.s, swift_str(at)))
        }
        _ if cx.json()
            && (int_enum
                || matches!(cx.swift_type(ty).as_str(), "UInt64" | "Int64")
                || cddlc_codegen::key_is_integer(ty, cx.module)) =>
        {
            // JSON writes an integer key as text: read it back as the
            // integer, an alias of one too (RFC 8727's `iodef-BusinessImpact`).
            from_item(cx, ty, &E::n(format!("Cddl.keyItem({})", item.s)), at)
        }
        _ => from_item(cx, ty, item, at),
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

/// A Swift literal of the literal, as a value of `p`, or `None` when no
/// value of `p` is it (`-1` as a uint).
fn swift_literal(v: &LiteralValue, p: &Primitive) -> Option<String> {
    let int = |n: i128| -> Option<String> {
        if is_float(p) {
            Some(swift_float(n as f64))
        } else if matches!(p, Primitive::Uint) {
            (n >= 0 && n <= u64::MAX as i128).then(|| n.to_string())
        } else {
            (n >= i64::MIN as i128 && n <= i64::MAX as i128).then(|| swift_int(n))
        }
    };
    match v {
        LiteralValue::Bool(b) => Some(b.to_string()),
        LiteralValue::Text(s) => Some(swift_str(s)),
        LiteralValue::Uint(n) => int(*n as i128),
        LiteralValue::Int(n) => int(*n as i128),
        LiteralValue::Float(f) => Some(swift_float(*f)),
        LiteralValue::Bytes(b) => Some(swift_bytes(b)),
        LiteralValue::Null => None,
    }
}

/// A Swift boolean expression that holds when `x` (a value of primitive
/// `p`) meets the constraint, or `None` when it doesn't apply.
fn swift_check(cx: &Cx, c: &Constraint, p: &Primitive, x: &str) -> Option<String> {
    let len = match p {
        Primitive::Tstr => Some(format!("{x}.utf8.count")),
        Primitive::Bstr => Some(format!("{x}.count")),
        _ => None,
    };
    let is_uint = matches!(p, Primitive::Uint);
    let is_int = matches!(p, Primitive::Int);
    let numeric = is_uint || is_int || is_float(p);
    let bound = |n: i128| {
        if is_float(p) {
            swift_float(n as f64)
        } else {
            swift_int(n)
        }
    };
    let join = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join(" && "));
    let lt = |inclusive: bool| if inclusive { "<=" } else { "<" };
    match c {
        Constraint::SizeExact(n) => len.map(|l| format!("{l} == {n}")),
        Constraint::SizeRange { min, max } => {
            let l = len?;
            let mut parts = Vec::new();
            if let Some(lo) = min.filter(|lo| *lo > 0) {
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
                parts.push(format!("{x} >= {}", bound(lo as i128)));
            }
            match max {
                Some(hi) if is_uint && (*hi < 0 || (*hi == 0 && !*inclusive)) => {
                    return Some("false".into())
                }
                Some(hi) => parts.push(format!("{x} {} {}", lt(*inclusive), bound(*hi as i128))),
                None => {}
            }
            join(parts)
        }
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } if numeric => {
            if min.is_some_and(|lo| is_int && lo > i64::MAX as u64) {
                return Some("false".into());
            }
            let mut parts = Vec::new();
            if let Some(lo) = min.filter(|lo| *lo > 0) {
                parts.push(format!("{x} >= {}", bound(lo as i128)));
            }
            if let Some(hi) = max.filter(|hi| !is_int || *hi <= i64::MAX as u64) {
                if !(is_uint && *inclusive && hi == u64::MAX) {
                    parts.push(format!("{x} {} {}", lt(*inclusive), bound(hi as i128)));
                }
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
                parts.push(format!("{x} {ge} {}", swift_float(*lo)));
            }
            if let Some(hi) = max {
                parts.push(format!("{x} {le} {}", swift_float(*hi)));
            }
            join(parts)
        }
        Constraint::Eq(v) if literal_fits(v, p) => Some(match swift_literal(v, p) {
            Some(l) => format!("{x} == {l}"),
            None => "false".into(),
        }),
        Constraint::Ne(v) if literal_fits(v, p) => match swift_literal(v, p) {
            Some(l) => Some(format!("{x} != {l}")),
            None => None,
        },
        // `.bits`: no bit outside the mask is set.
        Constraint::Bits(bits) if is_uint => Some(format!(
            "{x} & ~0x{:x} == 0",
            cddlc_codegen::bits_mask_u64(bits)
        )),
        Constraint::Bits(bits) if matches!(p, Primitive::Bstr) => Some(format!(
            "Cddl.bitsIn({x}, {})",
            swift_bytes(&cddlc_codegen::bits_mask_bytes(bits))
        )),
        // `.regexp`, on the pattern's table; one with no table isn't checked.
        Constraint::Regexp {
            pattern,
            hook: None,
        } if matches!(p, Primitive::Tstr) => cx
            .regexps
            .get(pattern)
            .map(|name| format!("CddlRegexps.{name}.matches({x})")),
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

/// Throws unless `x` meets each constraint that applies to it. `step` is a
/// Swift expression for its step from the value being checked (`".temp"`),
/// so a decode error says where.
fn emit_checks(
    w: &mut IndentWriter,
    cx: &Cx,
    ty: &TypeRef,
    constraints: &[Constraint],
    x: &str,
    at: &str,
    step: &str,
) {
    let Some(p) = base_primitive(ty) else { return };
    for c in constraints {
        if let Some(check) = swift_check(cx, c, p, x) {
            w.line(&format!(
                "if !({check}) {{ try Cddl.violated({}, {}, {step}) }}",
                swift_str(at),
                swift_str(&describe(c))
            ));
        }
    }
}

/// The checks, into a block of their own: empty when there are none.
fn checks_block(
    cx: &Cx,
    ty: &TypeRef,
    constraints: &[Constraint],
    x: &str,
    at: &str,
    step: &str,
) -> Vec<String> {
    let mut inner = IndentWriter::new(4);
    emit_checks(&mut inner, cx, ty, constraints, x, at, step);
    inner
        .finish()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

/// `expr`, a step down from where the decoder is: an error in it says where.
fn step(step: &str, e: &E) -> E {
    E::t(format!("Cddl.step({step}, {})", e.closure()))
}

/// A map member's step, as a Swift string literal.
fn member_step(cx: &Cx, key: &FieldKey) -> String {
    swift_str(&cddlc_codegen::path_step(key, cx.json()))
}

/// Throws unless a repeated member's item count, `n`, is within its bounds.
fn emit_repeat_check(w: &mut IndentWriter, occ: &Occurrence, n: &str, at: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    let at = swift_str(at);
    if min > 0 {
        w.line(&format!(
            "if {n} < {min} {{ try Cddl.fail({at}, \"needs at least {min} items, got \\({n})\") }}"
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if {n} > {max} {{ try Cddl.fail({at}, \"has more than {max} items, got \\({n})\") }}"
        ));
    }
}

/// `encode` / `decode`, shared by every type.
fn emit_encode_decode(w: &mut IndentWriter, cx: &Cx, t: &str, value_type: &str) {
    let f = cx.format();
    w.blank();
    w.line(&format!(
        "/// Encodes a {t} as {f}; throws `CddlError` if it breaks a constraint."
    ));
    w.line(&format!(
        "public static func encode(_ v: {value_type}) throws -> [UInt8] {{"
    ));
    w.line("    try Cddl.encode(toItem(v))");
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Decodes a {t} from {f}; throws `CddlError` on invalid input."
    ));
    w.line(&format!(
        "public static func decode(_ data: [UInt8]) throws -> {value_type} {{"
    ));
    w.line("    try fromItem(Cddl.decode(data))");
    w.line("}");
}

/// The item a type writes: its tag around `raw`, if it has one.
fn tagged(tag: Option<cddlc_ir::CborTag>, raw: &str) -> String {
    match tag {
        Some(t) => format!("Cddl.tag({}, {raw})", t.0),
        None => raw.to_owned(),
    }
}

/// The item a type reads: `raw` with its tag taken off, if it has one.
fn untagged(tag: Option<cddlc_ir::CborTag>, t: &str) -> E {
    match tag {
        Some(tag) => E::t(format!("Cddl.untag(raw, {}, {})", tag.0, swift_str(t))),
        None => E::n("raw"),
    }
}

/// `return try Cddl.validating(raw, v, T.validate)`: a control the value
/// breaks is reported at the item it was read from.
fn emit_validated(w: &mut IndentWriter, t: &str, value: &str) {
    w.line(&format!("let v = {value}"));
    w.line(&format!("return try Cddl.validating(raw, v, {t}.validate)"));
}

// ── Struct ────────────────────────────────────────────────────────────────────

/// A member's default in the initializer: none when required.
fn member_default(f: &FieldDef) -> Option<&'static str> {
    match &f.occurrence {
        Occurrence::Optional => Some("nil"),
        o if o.is_repeated() && cddlc_codegen::repeat_bounds(o).0 == 0 => Some("[]"),
        _ => None,
    }
}

/// Whether a member is held in a box: its type holds the struct again, which
/// a Swift struct can't hold in place.
fn boxed(cx: &Cx, s: &StructDef, f: &FieldDef) -> bool {
    cddlc_codegen::is_indirect(&s.name, &f.ty, cx.module)
}

/// Whether a choice's alternative takes only negative integers (`nint`):
/// it mustn't take an unsigned one (dgtlrift/cddlc#136).
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { min: None, max: Some(m), .. } if *m < 0))
}

/// The type of a map's other entries.
fn rest_type(cx: &Cx, r: &cddlc_ir::MapRest) -> String {
    format!(
        "[CddlPair<{}, {}>]",
        rest_key_type(cx, r),
        cx.swift_type(&r.val_ty)
    )
}

fn rest_key_type(cx: &Cx, r: &cddlc_ir::MapRest) -> String {
    if rest_text(cx, r) {
        "String".into()
    } else {
        cx.swift_type(&r.key_ty)
    }
}

/// The names a map with several computed members gets for its other entries'
/// wire order (dgtlrift/cddlc#136): its nested member enum, place struct and
/// entry enum, and its order and walk properties; with a `Cddlc` / `cddlc`
/// prefix if the schema takes them.
struct WireOrderNames {
    member: String,
    place: String,
    entry: String,
    order: String,
    others: String,
}

fn wire_order_names(cx: &Cx, s: &StructDef) -> WireOrderNames {
    let (props, rest_props) = prop_names(s);
    let type_taken = |n: &str| cx.module.types.keys().any(|t| cx.type_name(t) == n);
    let ty = |n: &str| {
        if type_taken(n) {
            format!("Cddlc{n}")
        } else {
            n.to_string()
        }
    };
    let prop = |n: &str| {
        if props.iter().chain(&rest_props).any(|p| p == n) {
            format!("cddlc{}{}", n[..1].to_uppercase(), &n[1..])
        } else {
            n.to_string()
        }
    };
    WireOrderNames {
        member: ty("OtherMember"),
        place: ty("OtherPlace"),
        entry: ty("Other"),
        order: prop("otherOrder"),
        others: prop("others"),
    }
}

/// A map with several computed members' types for its other entries' wire
/// order and its walk over them, with the member each went to (dgtlrift/cddlc#136).
fn emit_wire_order(w: &mut IndentWriter, cx: &Cx, s: &StructDef, n: &WireOrderNames) {
    let (_, rest_props) = prop_names(s);
    let rests: Vec<&cddlc_ir::MapRest> = s.rest.iter().chain(&s.more_rests).collect();
    w.blank();
    w.line("/// A computed member, in the wire order.");
    w.line(&format!("public enum {}: Hashable, Sendable {{", n.member));
    w.indent();
    for p in &rest_props {
        w.line(&format!("case {p}"));
    }
    w.dedent();
    w.line("}");
    w.blank();
    w.line("/// An other entry's member and its index there.");
    w.line(&format!("public struct {}: Hashable, Sendable {{", n.place));
    w.indent();
    w.line(&format!("public var member: {}", n.member));
    w.line("public var index: Int");
    w.line(&format!(
        "public init(_ member: {}, _ index: Int) {{",
        n.member
    ));
    w.line("    self.member = member");
    w.line("    self.index = index");
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("/// An other entry: the computed member it went to, its key and its value.");
    w.line(&format!("public enum {}: Hashable, Sendable {{", n.entry));
    w.indent();
    for (r, p) in rests.iter().zip(&rest_props) {
        w.line(&format!(
            "case {p}({}, {})",
            rest_key_type(cx, r),
            cx.swift_type(&r.val_ty)
        ));
    }
    w.dedent();
    w.line("}");
    w.blank();
    w.line("/// The other entries in the order they were decoded, with the computed");
    w.line("/// member each went to; then those added since, each member's in turn.");
    w.line(&format!("public var {}: [{}] {{", n.others, n.entry));
    w.indent();
    w.line(&format!("var out: [{}] = []", n.entry));
    w.line(&format!("var seen = Set<{}>()", n.place));
    w.line(&format!(
        "for o in {}.places where !seen.contains(o) {{",
        n.order
    ));
    w.indent();
    w.line("switch o.member {");
    for p in &rest_props {
        w.line(&format!("case .{p}:"));
        w.line(&format!(
            "    if o.index >= 0, o.index < {p}.count {{ seen.insert(o); out.append(.{p}({p}[o.index].key, {p}[o.index].value)) }}"
        ));
    }
    w.line("}");
    w.dedent();
    w.line("}");
    for p in &rest_props {
        w.line(&format!(
            "for (i, e) in {p}.enumerated() where !seen.contains({}(.{p}, i)) {{",
            n.place
        ));
        w.line(&format!("    out.append(.{p}(e.key, e.value))"));
        w.line("}");
    }
    w.line("return out");
    w.dedent();
    w.line("}");
}

fn emit_struct(w: &mut IndentWriter, cx: &Cx, s: &StructDef) {
    let t = cx.type_name(&s.name);
    let (props, rest_props) = prop_names(s);
    let rests: Vec<&cddlc_ir::MapRest> = s.rest.iter().chain(&s.more_rests).collect();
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
    w.line(&format!("public struct {t}: Hashable, Sendable {{"));
    w.indent();
    for (f, p) in s.fields.iter().zip(&props) {
        let ty = cx.member_type(&f.ty, &f.occurrence);
        if let Some(d) = f.doc.as_deref().filter(|d| !d.trim().is_empty()) {
            for l in d.lines() {
                w.line(&format!("/// {l}").trim_end().to_owned());
            }
        }
        if boxed(cx, s, f) {
            w.line(&format!("public var {p}: {ty} {{"));
            w.line(&format!("    get {{ _box_{p}.value }}"));
            w.line(&format!("    set {{ _box_{p} = CddlBox(newValue) }}"));
            w.line("}");
            w.line(&format!("private var _box_{p}: CddlBox<{ty}>"));
        } else {
            w.line(&format!("public var {p}: {ty}"));
        }
    }
    for (i, (r, p)) in rests.iter().zip(&rest_props).enumerate() {
        if i == 0 {
            w.line("/// The map's other entries, in order.");
        } else {
            w.line("/// Other entries the members before it don't take, in order.");
        }
        w.line(&format!("public var {p}: {}", rest_type(cx, r)));
    }
    let wire = (!s.more_rests.is_empty()).then(|| wire_order_names(cx, s));
    if let Some(n) = &wire {
        w.line("/// The order the other entries were decoded in: the member each went to and");
        w.line("/// its index there; see `others`. It takes no part in comparisons.");
        w.line(&format!(
            "public var {}: CddlWireOrder<{}>",
            n.order, n.place
        ));
    }
    w.blank();

    // The initializer, members in order; optional ones default to nil.
    let mut params = Vec::new();
    for (f, p) in s.fields.iter().zip(&props) {
        let ty = cx.member_type(&f.ty, &f.occurrence);
        params.push(match member_default(f) {
            Some(d) => format!("{p}: {ty} = {d}"),
            None => format!("{p}: {ty}"),
        });
    }
    for (r, p) in rests.iter().zip(&rest_props) {
        params.push(format!("{p}: {} = []", rest_type(cx, r)));
    }
    if let Some(n) = &wire {
        params.push(format!("{}: [{}] = []", n.order, n.place));
    }
    w.line(&format!("public init({}) {{", params.join(", ")));
    w.indent();
    for (f, p) in s.fields.iter().zip(&props) {
        if boxed(cx, s, f) {
            w.line(&format!("self._box_{p} = CddlBox({p})"));
        } else {
            w.line(&format!("self.{p} = {p}"));
        }
    }
    for p in &rest_props {
        w.line(&format!("self.{p} = {p}"));
    }
    if let Some(n) = &wire {
        w.line(&format!("self.{o} = CddlWireOrder({o})", o = n.order));
    }
    w.dedent();
    w.line("}");
    if let Some(n) = &wire {
        emit_wire_order(w, cx, s, n);
    }
    w.blank();

    // validate
    w.line("/// Checks each member's CDDL constraints; throws `CddlError` if one fails.");
    w.line(&format!("public static func validate(_ v: {t}) throws {{"));
    w.indent();
    for (i, (f, p)) in s.fields.iter().zip(&props).enumerate() {
        let m = format!("v.{p}");
        let at = format!("{t}.{}", f.name);
        let st = if s.encoding == StructEncoding::Array {
            swift_str(&format!("[{i}]"))
        } else {
            member_step(cx, &f.key)
        };
        match &f.occurrence {
            Occurrence::Optional => {
                let body = checks_block(cx, &f.ty, &f.constraints, "x", &at, &st);
                if !body.is_empty() {
                    w.line(&format!("if let x = {m} {{"));
                    w.indent();
                    for l in body {
                        w.line(&l);
                    }
                    w.dedent();
                    w.line("}");
                }
            }
            o if o.is_repeated() => {
                emit_repeat_check(w, o, &format!("{m}.count"), &at);
                let body = checks_block(
                    cx,
                    &f.ty,
                    &f.constraints,
                    "x",
                    &at,
                    &format!("{st} + \"[\\(i)]\""),
                );
                if !body.is_empty() {
                    w.line(&format!("for (i, x) in {m}.enumerated() {{"));
                    w.indent();
                    for l in body {
                        w.line(&l);
                    }
                    w.dedent();
                    w.line("}");
                }
            }
            _ => emit_checks(w, cx, &f.ty, &f.constraints, &m, &at, &st),
        }
    }
    // The map's other entries: keys no member has.
    for (r, p) in rests.iter().zip(&rest_props) {
        let m = format!("v.{p}");
        let at = format!("{t}.{}", r.name);
        if rest_text(cx, r) {
            w.line(&format!(
                "for e in {m} where [{}].contains(e.key) {{",
                named_keys(s)
            ));
            w.line(&format!(
                "    try Cddl.fail({}, \"other entry \" + e.key + \" is a named member's key\")",
                swift_str(&at)
            ));
            w.line("}");
        } else {
            let (texts, ints) = typed_named_keys(cx, s);
            let key = to_item(cx, &r.key_ty, "e.key", &format!("{at} key"));
            w.line(&format!("for e in {m} {{"));
            w.indent();
            w.line(&format!(
                "if {} {{ try Cddl.fail({}, \"other entry is a named member's key\") }}",
                stmt(
                    key.t,
                    &format!("Cddl.isNamedKey({}, [{texts}], [{ints}])", key.s)
                ),
                swift_str(&at)
            ));
            w.dedent();
            w.line("}");
        }
        if rests.len() > 1 {
            // Each member with computed keys has from its fewest to its most
            // entries (dgtlrift/cddlc#136).
            let (min, max) = cddlc_ir::member_bounds(&r.occurrence);
            let at = swift_str(&at);
            if min > 0 {
                w.line(&format!(
                    "if {m}.count < {min} {{ try Cddl.fail({at}, \"needs at least {min} entries, got \\({m}.count)\") }}"
                ));
            }
            if let Some(max) = max {
                w.line(&format!(
                    "if {m}.count > {max} {{ try Cddl.fail({at}, \"has more than {max} entries, got \\({m}.count)\") }}"
                ));
            }
        } else if matches!(r.occurrence, Occurrence::OneOrMore { .. }) {
            w.line(&format!(
                "if {m}.isEmpty {{ try Cddl.fail({}, \"needs at least one other entry\") }}",
                swift_str(&at)
            ));
        }
    }
    w.dedent();
    w.line("}");
    w.blank();

    if s.encoding == StructEncoding::Array {
        emit_record_items(w, cx, s, &t, &props);
    } else {
        emit_map_items(w, cx, s, &t, &props, &rest_props);
    }
    emit_encode_decode(w, cx, &t, &t);
    w.dedent();
    w.line("}");
}

/// Whether a map's other entries have text keys, rather than integers or a
/// choice.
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

/// The named members' keys by type, as Swift list items: texts, and
/// integers as their decimal text.
fn typed_named_keys(cx: &Cx, s: &StructDef) -> (String, String) {
    let mut texts = Vec::new();
    let mut ints = Vec::new();
    for f in &s.fields {
        match &f.key {
            // JSON's keys are all text (dgtlrift/cddlc#136).
            k if cx.json() => texts.push(swift_str(&cddlc_codegen::field_key_json(k))),
            FieldKey::Text(t) => texts.push(swift_str(t)),
            FieldKey::Int(i) => ints.push(swift_str(&i.to_string())),
            FieldKey::Uint(u) => ints.push(swift_str(&u.to_string())),
        }
    }
    (texts.join(", "), ints.join(", "))
}

/// The member keys of a map, as a Swift list of their texts.
fn named_keys(s: &StructDef) -> String {
    s.fields
        .iter()
        .map(|f| swift_str(&cddlc_codegen::field_key_json(&f.key)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A map's `toItem` / `fromItem`.
fn emit_map_items(
    w: &mut IndentWriter,
    cx: &Cx,
    s: &StructDef,
    t: &str,
    props: &[String],
    rest_props: &[String],
) {
    let rests: Vec<&cddlc_ir::MapRest> = s.rest.iter().chain(&s.more_rests).collect();
    let prop_of = |f: &FieldDef| -> &str {
        let i = s
            .fields
            .iter()
            .position(|g| std::ptr::eq(g, f))
            .unwrap_or(0);
        &props[i]
    };
    w.line(&format!(
        "/// A {t} as a map item, its members in schema order."
    ));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line(&format!("try {t}.validate(v)"));
    if s.fields.is_empty() && s.rest.is_none() {
        w.line("let m: [CddlEntry] = []");
    } else {
        w.line("var m: [CddlEntry] = []");
    }
    let mut fields: Vec<&FieldDef> = s.fields.iter().collect();
    if cx.opts.dcbor {
        fields.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
    }
    for f in fields {
        let m = format!("v.{}", prop_of(f));
        let at = format!("{t}.{}", f.name);
        let key = key_item(&f.key);
        match &f.occurrence {
            Occurrence::Optional => {
                let e = to_item(cx, &f.ty, "x", &at);
                w.line(&format!(
                    "if let x = {m} {{ {} }}",
                    stmt(e.t, &format!("m.append(CddlEntry({key}, {}))", e.s))
                ));
            }
            o if o.is_repeated() => {
                let e = to_item(cx, &f.ty, "$0", &at);
                w.line(&stmt(
                    e.t,
                    &format!(
                        "m.append(CddlEntry({key}, Cddl.array({m}.map({}))))",
                        e.closure()
                    ),
                ));
            }
            _ => {
                let e = to_item(cx, &f.ty, &m, &at);
                w.line(&stmt(e.t, &format!("m.append(CddlEntry({key}, {}))", e.s)));
            }
        }
    }
    if !rests.is_empty() {
        w.line("var rest: [CddlEntry] = []");
    }
    for (r, p) in rests.iter().zip(rest_props) {
        let at = format!("{t}.{}", r.name);
        let k = if rest_text(cx, r) {
            E::n("Cddl.text(e.key)")
        } else {
            to_item(cx, &r.key_ty, "e.key", &format!("{at} key"))
        };
        let x = to_item(cx, &r.val_ty, "e.value", &at);
        w.line(&format!(
            "for e in v.{p} {{ {} }}",
            stmt(
                k.t || x.t,
                &format!("rest.append(CddlEntry({}, {}))", k.s, x.s)
            )
        ));
    }
    if !rests.is_empty() {
        w.line("m += rest");
        // dCBOR: the other entries among the named members, all in the
        // order of their encoded keys (dgtlrift/cddlc#506).
        if cx.opts.dcbor {
            w.line("m = try Cddl.sortPairs(m)");
        }
    }
    w.line(&format!("return {}", tagged(s.tagged, "Cddl.map(m)")));
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "/// Reads a {t} from a map item, checking each member's kind and constraints."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    w.line(&format!("let map = {}", untagged(s.tagged, t).tr()));
    // With several members with computed keys, each is tried in turn on the
    // key (dgtlrift/cddlc#136).
    let several = rests.len() > 1;
    let typed = several || s.rest.as_ref().is_some_and(|r| !rest_text(cx, r));
    if typed {
        // `1` and `"1"` may both be keys: the named members are those whose
        // keys match by type.
        let (texts, ints) = typed_named_keys(cx, s);
        w.line(&format!(
            "{} = try Cddl.namedMembers(map, {}, [{texts}], [{ints}])",
            if s.fields.is_empty() { "_" } else { "let m" },
            swift_str(t)
        ));
    } else {
        w.line(&format!("let m = try Cddl.asMap(map, {})", swift_str(t)));
    }
    // A map has only the members its schema gives it, unless it has other
    // entries.
    if s.rest.is_none() {
        w.line(&format!(
            "try Cddl.onlyNamed(m, [{}], {})",
            named_keys(s),
            swift_str(t)
        ));
    }
    // A member the map lacks is an error at the map.
    let required: Vec<String> = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .map(|f| swift_str(&cddlc_codegen::field_key_json(&f.key)))
        .collect();
    if !required.is_empty() {
        w.line(&format!(
            "try Cddl.requireAll(m, [{}], {}, map)",
            required.join(", "),
            swift_str(t)
        ));
    }
    let mut args = Vec::new();
    for (i, f) in s.fields.iter().enumerate() {
        let key = swift_str(&cddlc_codegen::field_key_json(&f.key));
        let at = format!("{t}.{}", cddlc_codegen::field_key_json(&f.key));
        let st = member_step(cx, &f.key);
        let ty = cx.member_type(&f.ty, &f.occurrence);
        let item = E::n(format!("m[{key}]!"));
        let e = match &f.occurrence {
            // A null that's there is kept for a member that may be null; for
            // any other, it means absent.
            Occurrence::Optional => {
                let read = step(&st, &from_item(cx, &f.ty, &item, &at));
                E::t(format!(
                    "Cddl.present(m, {key}{}) ? {} : nil",
                    if cx.may_be_null(&f.ty) { ", true" } else { "" },
                    read.s
                ))
            }
            o if o.is_repeated() => {
                let each = E::t(format!(
                    "Cddl.each(Cddl.asArray({}, {}), {})",
                    item.s,
                    swift_str(&at),
                    from_item(cx, &f.ty, &E::n("$0"), &at).closure()
                ));
                E::t(format!(
                    "Cddl.present(m, {key}) ? {} : []",
                    step(&st, &each).s
                ))
            }
            _ => step(&st, &from_item(cx, &f.ty, &item, &at)),
        };
        w.line(&format!("let f{i}: {ty} = {}", e.tr()));
        args.push(format!("{}: f{i}", props[i]));
    }
    if several {
        let n = wire_order_names(cx, s);
        emit_routed_rests(w, cx, s, t, &rests, &n);
        for (i, p) in rest_props.iter().enumerate() {
            args.push(format!("{p}: rest{}", rest_suffix(i)));
        }
        args.push(format!("{}: order", n.order));
    } else if let (Some(r), Some(p)) = (s.rest.as_ref().filter(|_| typed), rest_props.first()) {
        let (texts, ints) = typed_named_keys(cx, s);
        let kt = cx.swift_type(&r.key_ty);
        let vt = cx.swift_type(&r.val_ty);
        w.line(&format!("var rest: [CddlPair<{kt}, {vt}>] = []"));
        w.line(&format!(
            "for p in try Cddl.asPairs(map, {}) where !Cddl.isNamedKey(p.key, [{texts}], [{ints}]) {{",
            swift_str(t)
        ));
        w.indent();
        let k = from_item(cx, &r.key_ty, &E::n("p.key"), &format!("{t} key"));
        w.line(&format!(
            "let k: {kt} = try Cddl.step(Cddl.keyStep(p.key), {{ try Cddl.otherKey(p.value, {}, {}) }})",
            swift_str(&format!("no other members ({t})")),
            k.closure()
        ));
        let x = from_item(cx, &r.val_ty, &E::n("p.value"), &format!("{t} value"));
        w.line(&format!(
            "let x: {vt} = {}",
            step("Cddl.keyStep(p.key)", &x).tr()
        ));
        w.line("rest.append(CddlPair(k, x))");
        w.dedent();
        w.line("}");
        args.push(format!("{p}: rest"));
    } else if let (Some(r), Some(p)) = (&s.rest, rest_props.first()) {
        let vt = cx.swift_type(&r.val_ty);
        w.line(&format!("let named: [String] = [{}]", named_keys(s)));
        w.line(&format!("var rest: [CddlPair<String, {vt}>] = []"));
        w.line("for k in m.keys where !named.contains(k) {");
        w.indent();
        let x = from_item(cx, &r.val_ty, &E::n("m[k]!"), &format!("{t} value"));
        w.line(&format!(
            "let x: {vt} = {}",
            step("Cddl.textStep(k)", &x).tr()
        ));
        w.line("rest.append(CddlPair(k, x))");
        w.dedent();
        w.line("}");
        args.push(format!("{p}: rest"));
    }
    emit_validated(w, t, &format!("{t}({})", args.join(", ")));
    w.dedent();
    w.line("}");
}

/// The local a member with computed keys is read into: `rest`, `rest2`, ...
fn rest_suffix(i: usize) -> String {
    if i == 0 {
        String::new()
    } else {
        (i + 1).to_string()
    }
}

/// The routing of a map's entries among several members with computed keys
/// (dgtlrift/cddlc#136): an entry no named member takes goes to the first
/// member, in schema order, whose key type it is and that has room for it.
fn emit_routed_rests(
    w: &mut IndentWriter,
    cx: &Cx,
    s: &StructDef,
    t: &str,
    rests: &[&cddlc_ir::MapRest],
    n: &WireOrderNames,
) {
    let (texts, ints) = typed_named_keys(cx, s);
    let (_, rest_props) = prop_names(s);
    for (i, r) in rests.iter().enumerate() {
        w.line(&format!(
            "var rest{}: {} = []",
            rest_suffix(i),
            rest_type(cx, r)
        ));
    }
    w.line(&format!("var order: [{t}.{}] = []", n.place));
    w.line(&format!(
        "for p in try Cddl.asPairs(map, {}) where !Cddl.isNamedKey(p.key, [{texts}], [{ints}]) {{",
        swift_str(t)
    ));
    w.indent();
    for (i, r) in rests.iter().enumerate() {
        let local = format!("rest{}", rest_suffix(i));
        let k = if rest_text(cx, r) {
            E::t("Cddl.asText(p.key, \"\")")
        } else {
            from_item(cx, &r.key_ty, &E::n("p.key"), &format!("{t} key"))
        };
        let room = match cddlc_ir::member_bounds(&r.occurrence).1 {
            Some(max) => format!("{local}.count < {max}, "),
            None => String::new(),
        };
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: String = r
            .key_constraints
            .iter()
            .filter_map(|c| swift_check(cx, c, &Primitive::Tstr, "k"))
            .map(|c| format!(", {c}"))
            .collect();
        w.line(&format!(
            "if {room}let k: {} = Cddl.tryKey({}){key_ok} {{",
            rest_key_type(cx, r),
            k.closure()
        ));
        w.indent();
        let x = from_item(cx, &r.val_ty, &E::n("p.value"), &format!("{t} value"));
        w.line(&format!(
            "let x: {} = {}",
            cx.swift_type(&r.val_ty),
            step("Cddl.keyStep(p.key)", &x).tr()
        ));
        w.line(&format!(
            "order.append({t}.{}(.{}, {local}.count))",
            n.place, rest_props[i]
        ));
        w.line(&format!("{local}.append(CddlPair(k, x))"));
        w.line("continue");
        w.dedent();
        w.line("}");
    }
    // No member takes it.
    w.line(&format!(
        "try Cddl.step(Cddl.keyStep(p.key)) {{ try Cddl.bad(\"\", {0}, p.value, {0}) }}",
        swift_str(&format!("no other members ({t})"))
    ));
    w.dedent();
    w.line("}");
}

/// A record's `toItem` / `fromItem`: an array of the members' values, in
/// order. Optional members come last: those set are written up to the first
/// unset one, and one set after an unset one is an error.
fn emit_record_items(w: &mut IndentWriter, cx: &Cx, s: &StructDef, t: &str, props: &[String]) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_items_matched(w, cx, s, t, props);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_items_repeated(w, cx, s, ri, t, props);
        return;
    }
    w.line(&format!(
        "/// A {t} as an array item, its members in order."
    ));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line(&format!("try {t}.validate(v)"));
    // `[]` has no members to add: a `var` it never changes is a warning,
    // which the build treats as an error.
    w.line(if s.fields.is_empty() {
        "let a: [CddlItem] = []"
    } else {
        "var a: [CddlItem] = []"
    });
    let mut gap = false;
    let mut first_optional = true;
    for (f, p) in s.fields.iter().zip(props) {
        let m = format!("v.{p}");
        let at = format!("{t}.{}", f.name);
        if f.occurrence.is_required() {
            let e = to_item(cx, &f.ty, &m, &at);
            w.line(&stmt(e.t, &format!("a.append({})", e.s)));
        } else {
            if !gap {
                w.line("var gap = false");
                gap = true;
            }
            let e = to_item(cx, &f.ty, "x", &at);
            w.line(&format!("if let x = {m} {{"));
            w.indent();
            if !first_optional {
                w.line(&format!(
                    "if gap {{ try Cddl.fail({}, \"set, but an optional member before it isn't\") }}",
                    swift_str(&at)
                ));
            }
            w.line(&stmt(e.t, &format!("a.append({})", e.s)));
            w.dedent();
            w.line("} else {");
            w.line("    gap = true");
            w.line("}");
            first_optional = false;
        }
    }
    if gap {
        w.line("_ = gap");
    }
    w.line(&format!("return {}", tagged(s.tagged, "Cddl.array(a)")));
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
        "/// Reads a {t} from an array item, checking each member's kind and constraints."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    let un = untagged(s.tagged, t);
    w.line(&format!(
        "let a = try Cddl.asArray({}, {})",
        un.s,
        swift_str(t)
    ));
    w.line("let n = a.count");
    let want = if required == total {
        required.to_string()
    } else {
        format!("{required} to {total}")
    };
    w.line(&format!(
        "if n < {required} || n > {total} {{ try Cddl.fail({}, \"expected {want} items, got \\(n)\") }}",
        swift_str(t)
    ));
    // One optional member before required ones: there when the array holds
    // every member; those after it move down one when it isn't.
    let before = cddlc_codegen::record_optionals_before(s);
    let mut args = Vec::new();
    for (i, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        let ty = cx.member_type(&f.ty, &f.occurrence);
        let (item, st) = match &before {
            Some(b) if b[i] > 0 => {
                let x = required + b[i];
                let idx = format!("(n >= {x} ? {i} : {i} - ({x} - n))");
                (format!("a[{idx}]"), format!("\"[\\({idx})]\""))
            }
            _ => (format!("a[{i}]"), swift_str(&format!("[{i}]"))),
        };
        let read = step(&st, &from_item(cx, &f.ty, &E::n(item), &at));
        let e = if f.occurrence.is_required() {
            read
        } else {
            let present = match &before {
                Some(b) => format!("n > {}", required + b[i]),
                None => format!("n > {i}"),
            };
            E::t(format!("{present} ? {} : nil", read.s))
        };
        w.line(&format!("let f{i}: {ty} = {}", e.tr()));
        args.push(format!("{}: f{i}", props[i]));
    }
    emit_validated(w, t, &format!("{t}({})", args.join(", ")));
    w.dedent();
    w.line("}");
}

/// A record matched by type (dgtlrift/cddlc#134): every present item, in
/// order; `Cddl.match` says which items each member takes, an item fitting a
/// member when it reads as the member's type and meets its controls.
fn emit_record_items_matched(
    w: &mut IndentWriter,
    cx: &Cx,
    s: &StructDef,
    t: &str,
    props: &[String],
) {
    w.line(&format!(
        "/// A {t} as an array item, its members in order."
    ));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line(&format!("try {t}.validate(v)"));
    w.line("var a: [CddlItem] = []");
    for (f, p) in s.fields.iter().zip(props) {
        let m = format!("v.{p}");
        let at = format!("{t}.{}", f.name);
        if f.occurrence.is_repeated() {
            let e = to_item(cx, &f.ty, "x", &at);
            w.line(&format!(
                "for x in {m} {{ {} }}",
                stmt(e.t, &format!("a.append({})", e.s))
            ));
        } else if f.occurrence.is_required() {
            let e = to_item(cx, &f.ty, &m, &at);
            w.line(&stmt(e.t, &format!("a.append({})", e.s)));
        } else {
            let e = to_item(cx, &f.ty, "x", &at);
            w.line(&format!(
                "if let x = {m} {{ {} }}",
                stmt(e.t, &format!("a.append({})", e.s))
            ));
        }
    }
    w.line(&format!("return {}", tagged(s.tagged, "Cddl.array(a)")));
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "/// Reads a {t} from an array item, checking each member's kind and constraints."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    w.line(&format!(
        "let a = try Cddl.asArray({}, {})",
        untagged(s.tagged, t).s,
        swift_str(t)
    ));
    w.line("func fit(_ m: Int, _ i: Int) -> Bool {");
    w.indent();
    w.line("do {");
    w.indent();
    w.line("switch m {");
    for (k, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        w.line(&format!("case {k}:"));
        w.indent();
        let e = from_item(cx, &f.ty, &E::n("a[i]"), &at);
        w.line(&format!("let x: {} = {}", cx.swift_type(&f.ty), e.tr()));
        for l in checks_block(cx, &f.ty, &f.constraints, "x", &at, "\"\"") {
            w.line(l.trim_start());
        }
        w.line("_ = x");
        w.dedent();
    }
    w.line("default: return false");
    w.line("}");
    w.line("return true");
    w.dedent();
    w.line("} catch {");
    w.line("    return false");
    w.line("}");
    w.dedent();
    w.line("}");
    let bounds: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| match max {
            Some(m) => format!("({min}, {m})"),
            None => format!("({min}, nil)"),
        })
        .collect();
    w.line(&format!(
        "let (matched, stuck) = Cddl.match([{}], a.count, fit)",
        bounds.join(", ")
    ));
    let need: u64 = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|b| b.0)
        .sum();
    w.line("guard let counts = matched else {");
    w.line(&format!(
        "    if stuck >= a.count {{ try Cddl.fail({}, \"expected at least {need} items, got \\(a.count)\") }}",
        swift_str(t)
    ));
    w.line(&format!(
        "    try Cddl.step(\"[\\(stuck)]\") {{ try Cddl.fail({}, \"an item no member takes\") }}",
        swift_str(t)
    ));
    w.line("}");
    w.line("var pos = 0");
    let mut args = Vec::new();
    for (k, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        let ty = cx.member_type(&f.ty, &f.occurrence);
        let e = if f.occurrence.is_repeated() {
            E::t(format!(
                "Cddl.each(Array(a[pos..<(pos + counts[{k}])]), first: pos, {})",
                from_item(cx, &f.ty, &E::n("$0"), &at).closure()
            ))
        } else {
            step("\"[\\(pos)]\"", &from_item(cx, &f.ty, &E::n("a[pos]"), &at))
        };
        if f.occurrence.is_required() {
            w.line(&format!("let f{k}: {ty} = {}", e.tr()));
            w.line("pos += 1");
        } else if f.occurrence.is_repeated() {
            w.line(&format!("let f{k}: {ty} = {}", e.tr()));
            w.line(&format!("pos += counts[{k}]"));
        } else {
            w.line(&format!(
                "let f{k}: {ty} = counts[{k}] > 0 ? {} : nil",
                e.tr()
            ));
            w.line(&format!("pos += counts[{k}]"));
        }
        args.push(format!("{}: f{k}", props[k]));
    }
    w.line("_ = pos");
    emit_validated(w, t, &format!("{t}({})", args.join(", ")));
    w.dedent();
    w.line("}");
}

/// A record with a repeated member (`[primary, * extension, payload]`): the
/// member's items go inline, and the array's length says how many there are.
fn emit_record_items_repeated(
    w: &mut IndentWriter,
    cx: &Cx,
    s: &StructDef,
    ri: usize,
    t: &str,
    props: &[String],
) {
    let fixed = s.fields.len() - 1;
    w.line(&format!(
        "/// A {t} as an array item, its members in order."
    ));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line(&format!("try {t}.validate(v)"));
    w.line("var a: [CddlItem] = []");
    for (f, p) in s.fields.iter().zip(props) {
        let m = format!("v.{p}");
        let at = format!("{t}.{}", f.name);
        if f.occurrence.is_repeated() {
            let e = to_item(cx, &f.ty, "x", &at);
            w.line(&format!(
                "for x in {m} {{ {} }}",
                stmt(e.t, &format!("a.append({})", e.s))
            ));
        } else {
            let e = to_item(cx, &f.ty, &m, &at);
            w.line(&stmt(e.t, &format!("a.append({})", e.s)));
        }
    }
    w.line(&format!("return {}", tagged(s.tagged, "Cddl.array(a)")));
    w.dedent();
    w.line("}");
    w.blank();

    let rf = &s.fields[ri];
    w.line(&format!(
        "/// Reads a {t} from an array item, checking each member's kind and constraints."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    w.line(&format!(
        "let a = try Cddl.asArray({}, {})",
        untagged(s.tagged, t).s,
        swift_str(t)
    ));
    w.line(&format!(
        "if a.count < {fixed} {{ try Cddl.fail({}, \"expected at least {fixed} items, got \\(a.count)\") }}",
        swift_str(t)
    ));
    w.line(&format!("let reps = a.count - {fixed}"));
    emit_repeat_check(w, &rf.occurrence, "reps", &format!("{t}.{}", rf.name));
    let mut args = Vec::new();
    for (i, f) in s.fields.iter().enumerate() {
        let at = format!("{t}.{}", f.name);
        let ty = cx.member_type(&f.ty, &f.occurrence);
        let e = if f.occurrence.is_repeated() {
            E::t(format!(
                "Cddl.each(Array(a[{i}..<({i} + reps)]), first: {i}, {})",
                from_item(cx, &f.ty, &E::n("$0"), &at).closure()
            ))
        } else if i < ri {
            step(
                &swift_str(&format!("[{i}]")),
                &from_item(cx, &f.ty, &E::n(format!("a[{i}]")), &at),
            )
        } else {
            step(
                &format!("\"[\\({} + reps)]\"", i - 1),
                &from_item(cx, &f.ty, &E::n(format!("a[{} + reps]", i - 1)), &at),
            )
        };
        w.line(&format!("let f{i}: {ty} = {}", e.tr()));
        args.push(format!("{}: f{i}", props[i]));
    }
    emit_validated(w, t, &format!("{t}({})", args.join(", ")));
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

/// How a choice is held in Swift.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EnumForm {
    /// Only text literals: `enum T: String`.
    Text,
    /// Only integer literals within Int64: `enum T: Int64`.
    Int,
    /// Anything else: an enum with associated values.
    Cases,
}

fn enum_form(e: &EnumDef) -> EnumForm {
    if e.variants.is_empty() {
        return EnumForm::Cases;
    }
    let distinct = |vals: Vec<String>| vals.iter().collect::<HashSet<_>>().len() == vals.len();
    if e.variants.iter().all(is_text_literal)
        && distinct(
            e.variants
                .iter()
                .map(cddlc_codegen::enum_variant_text)
                .collect(),
        )
    {
        return EnumForm::Text;
    }
    if e.variants
        .iter()
        .all(|v| int_literal(v).is_some_and(|n| n >= i64::MIN as i128 && n <= i64::MAX as i128))
        && distinct(
            e.variants
                .iter()
                .map(|v| int_literal(v).unwrap_or(0).to_string())
                .collect(),
        )
    {
        return EnumForm::Int;
    }
    EnumForm::Cases
}

/// Whether a choice is an enum with raw values (only text, or only integer,
/// literals).
pub fn has_raw_values(e: &EnumDef) -> bool {
    enum_form(e) != EnumForm::Cases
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

fn emit_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    match enum_form(e) {
        EnumForm::Text | EnumForm::Int => emit_raw_enum(w, cx, e),
        EnumForm::Cases => emit_cases_enum(w, cx, e),
    }
}

/// A choice of only text, or only integer, literals: an enum with raw values.
fn emit_raw_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    let t = cx.type_name(&e.name);
    let form = enum_form(e);
    let cases = case_names(e);
    doc(
        w,
        e.doc.as_deref(),
        &format!("One of the {} values.", e.name),
        e.deprecated,
    );
    let raw = if form == EnumForm::Text {
        "String"
    } else {
        "Int64"
    };
    w.line(&format!(
        "public enum {t}: {raw}, Hashable, Sendable, CaseIterable {{"
    ));
    w.indent();
    for (v, c) in e.variants.iter().zip(&cases) {
        let value = match form {
            EnumForm::Text => swift_str(&cddlc_codegen::enum_variant_text(v)),
            _ => swift_int(int_literal(v).unwrap_or(0)),
        };
        w.line(&format!("case {c} = {value}"));
    }
    w.blank();
    w.line("/// Every value is valid: nothing to check.");
    w.line(&format!(
        "public static func validate(_ v: {t}) throws {{}}"
    ));
    w.blank();
    w.line(&format!("/// A {t} as an item: its literal."));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    let item = if form == EnumForm::Text {
        "Cddl.text(v.rawValue)"
    } else {
        "Cddl.int(v.rawValue)"
    };
    w.line(&format!("    {}", tagged(e.tagged, item)));
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a {t} from an item; throws `CddlError` when it's none of the values."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    w.line(&format!("let item = {}", untagged(e.tagged, &t).tr()));
    if form == EnumForm::Text {
        w.line(&format!(
            "if case let .text(s) = item.kind, let v = {t}(rawValue: s) {{ return v }}"
        ));
    } else {
        w.line(&format!(
            "if case let .uint(n) = item.kind, n <= UInt64(Int64.max), let v = {t}(rawValue: Int64(n)) {{ return v }}"
        ));
        w.line(&format!(
            "if case let .nint(n) = item.kind, n <= UInt64(Int64.max), let v = {t}(rawValue: -1 - Int64(n)) {{ return v }}"
        ));
    }
    w.line(&format!(
        "try Cddl.noVariant({}, {}, item)",
        swift_str(&t),
        swift_str(&choice_text(e))
    ));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, &t);
    w.dedent();
    w.line("}");
}

/// Any other choice: an enum with a case per variant, holding its value if
/// it has one.
fn emit_cases_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    let t = cx.type_name(&e.name);
    let at = swift_str(&t);
    let cases = case_names(e);
    let case_of = |v: &EnumVariant| -> &str {
        let i = e
            .variants
            .iter()
            .position(|x| std::ptr::eq(x, v))
            .unwrap_or(0);
        &cases[i]
    };
    doc(
        w,
        e.doc.as_deref(),
        &format!(
            "One of the {} variants, with its value if it has one.",
            e.name
        ),
        e.deprecated,
    );
    let indirect = if e.variants.iter().any(has_payload) {
        "indirect "
    } else {
        ""
    };
    w.line(&format!("public {indirect}enum {t}: Hashable, Sendable {{"));
    w.indent();
    for (v, c) in e.variants.iter().zip(&cases) {
        if has_payload(v) {
            w.line(&format!("case {c}({})", cx.swift_type(&v.ty)));
        } else {
            w.line(&format!("case {c}"));
        }
    }
    w.blank();
    w.line("/// Each variant's value is checked as it's encoded: nothing more to check.");
    w.line(&format!(
        "public static func validate(_ v: {t}) throws {{}}"
    ));
    w.blank();

    // toItem
    w.line(&format!(
        "/// A {t} as an item: the variant's literal or value."
    ));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line("let raw: CddlItem");
    w.line("switch v {");
    for (v, c) in e.variants.iter().zip(&cases) {
        let (pat, raw) = if let Some(n) = int_literal(v) {
            (format!(".{c}"), E::n(format!("Cddl.int({})", swift_int(n))))
        } else if has_payload(v) {
            (
                format!(".{c}(let x)"),
                to_item(cx, &v.ty, "x", &format!("{t}.{c}")),
            )
        } else if is_nil(v) {
            // `null` is CBOR / JSON null, not text.
            (format!(".{c}"), E::n("Cddl.null()"))
        } else {
            (
                format!(".{c}"),
                E::n(format!(
                    "Cddl.text({})",
                    swift_str(&cddlc_codegen::enum_variant_text(v))
                )),
            )
        };
        w.line(&format!("case {pat}: raw = {}", raw.tr()));
    }
    w.line("}");
    w.line(&format!("return {}", tagged(e.tagged, "raw")));
    w.dedent();
    w.line("}");
    w.blank();

    // fromItem: literals first, then the variant whose kind the item has,
    // then each named alternative in turn.
    w.line(&format!(
        "/// Reads a {t} from an item: literals first, then by the item's kind."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    w.line(&format!("let item = {}", untagged(e.tagged, &t).tr()));
    let payload = |f: &dyn Fn(&Primitive) -> bool| {
        e.variants
            .iter()
            .find(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p)))
    };
    let text_lits: Vec<&EnumVariant> = e.variants.iter().filter(|v| is_text_literal(v)).collect();
    if let Some(v) = e.variants.iter().find(|v| is_nil(v)) {
        w.line(&format!("if item.isNull {{ return .{} }}", case_of(v)));
    }
    let tstr = payload(&|p| matches!(p, Primitive::Tstr));
    let uint = payload(&|p| matches!(p, Primitive::Uint));
    let int = payload(&|p| matches!(p, Primitive::Int));
    let float = payload(&|p| is_float(p));
    let boolean = payload(&|p| matches!(p, Primitive::Bool));
    let any_bytes = payload(&|p| matches!(p, Primitive::Bstr));
    // An `any` variant takes what the others don't.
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
            // A read that can't throw can't fail either: it's tried with the
            // others, after the branches.
            let read = from_item(cx, &v.ty, &E::n("item"), &t);
            if read.t {
                w.line(&format!(
                    "if let x = try? {} {{ return .{}(x) }}",
                    read.s,
                    case_of(v)
                ));
            }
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
    if !text_lits.is_empty() || tstr.is_some() {
        w.line("if case let .text(s) = item.kind {");
        w.indent();
        probe_before(w, &takes_text);
        for v in &text_lits {
            w.line(&format!(
                "if s == {} {{ return .{} }}",
                swift_str(&cddlc_codegen::enum_variant_text(v)),
                case_of(v)
            ));
        }
        if let Some(v) = tstr {
            w.line(&format!("return .{}(s)", case_of(v)));
        }
        if let Some(v) = json_bytes {
            w.line(&format!(
                "if let b = try? Cddl.asBytes(item, {at}) {{ return .{}(b) }}",
                case_of(v)
            ));
        }
        w.dedent();
        w.line("}");
    } else if let Some(v) = json_bytes {
        w.line(&format!(
            "if case .text = item.kind, let b = try? Cddl.asBytes(item, {at}) {{ return .{}(b) }}",
            case_of(v)
        ));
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
    // A `nint` alternative doesn't take an unsigned integer (dgtlrift/cddlc#136).
    let uint_int = int.filter(|v| !negative_only(&v.constraints));
    if !pos_lits.is_empty() || uint.is_some() || uint_int.is_some() || float.is_some() {
        w.line("if case let .uint(n) = item.kind {");
        w.indent();
        probe_before(w, &takes_uint);
        for (v, n) in &pos_lits {
            w.line(&format!("if n == {n} {{ return .{} }}", case_of(v)));
        }
        if let Some(v) = uint {
            w.line(&format!("return .{}(n)", case_of(v)));
        } else if let Some(v) = uint_int {
            w.line(&format!(
                "if n <= UInt64(Int64.max) {{ return .{}(Int64(n)) }}",
                case_of(v)
            ));
        } else if let Some(v) = float {
            w.line(&format!("return .{}(Double(n))", case_of(v)));
        }
        w.dedent();
        w.line("}");
    }
    if !neg_lits.is_empty() || int.is_some() || float.is_some() {
        w.line("if case let .nint(n) = item.kind {");
        w.indent();
        probe_before(w, &takes_nint);
        for (v, n) in &neg_lits {
            w.line(&format!(
                "if n == {} {{ return .{} }}",
                (-1 - *n) as u64,
                case_of(v)
            ));
        }
        if let Some(v) = int {
            w.line(&format!(
                "if n <= UInt64(Int64.max) {{ return .{}(-1 - Int64(n)) }}",
                case_of(v)
            ));
        } else if let Some(v) = float {
            w.line(&format!("return .{}(-1 - Double(n))", case_of(v)));
        }
        w.dedent();
        w.line("}");
    }
    if let Some(v) = float {
        w.line(&format!(
            "if case let .float(x, _) = item.kind {{ return .{}(x) }}",
            case_of(v)
        ));
    }
    if let Some(v) = boolean {
        w.line(&format!(
            "if case let .bool(b) = item.kind {{ return .{}(b) }}",
            case_of(v)
        ));
    }
    if let Some(v) = bytes {
        w.line(&format!(
            "if case let .bytes(b) = item.kind {{ return .{}(b) }}",
            case_of(v)
        ));
    }
    // Each named alternative in turn; why each didn't decode goes in the
    // error.
    let named: Vec<&EnumVariant> = e
        .variants
        .iter()
        .filter(|v| has_payload(v) && matches!(&v.ty, TypeRef::Named(_)))
        .collect();
    if !named.is_empty() && any_item.is_none() {
        w.line("var attempts: [String] = []");
    }
    for v in &named {
        let read = from_item(cx, &v.ty, &E::n("item"), &t);
        w.line("do {");
        w.line(&format!("    return .{}({})", case_of(v), read.tr()));
        if any_item.is_none() {
            w.line("} catch let e as CddlError {");
            w.line(&format!(
                "    attempts.append({} + e.message)",
                swift_str(&format!("{}: ", cddlc_codegen::cddl_variant_text(v)))
            ));
        } else {
            w.line("} catch is CddlError {");
        }
        w.line("}");
    }
    match any_item {
        Some(v) => w.line(&format!("return .{}(item)", case_of(v))),
        None => w.line(&format!(
            "try Cddl.noVariant({at}, {}, item{})",
            swift_str(&choice_text(e)),
            if named.is_empty() { "" } else { ", attempts" }
        )),
    }
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, &t);
    w.dedent();
    w.line("}");
}

// ── Array ─────────────────────────────────────────────────────────────────────

fn emit_array(w: &mut IndentWriter, cx: &Cx, a: &ArrayDef) {
    let t = cx.type_name(&a.name);
    let et = cx.swift_type(&a.element);
    doc(
        w,
        a.doc.as_deref(),
        &format!("The {} array: a list of its items.", a.name),
        a.deprecated,
    );
    w.line(&format!("public struct {t}: Hashable, Sendable {{"));
    w.indent();
    w.line(&format!("public var items: [{et}]"));
    w.blank();
    w.line(&format!("public init(_ items: [{et}] = []) {{"));
    w.line("    self.items = items");
    w.line("}");
    w.blank();
    w.line("/// Checks the items are within the array's bounds; throws `CddlError` if not.");
    w.line(&format!("public static func validate(_ v: {t}) throws {{"));
    w.indent();
    emit_repeat_check(w, &a.occurrence, "v.items.count", &t);
    w.dedent();
    w.line("}");
    w.blank();

    // A repeated group: each record's members, inline.
    let flat = match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => match cx.module.get(n) {
            Some(TypeDef::Struct(r)) => Some(r.fields.len()),
            _ => None,
        },
        _ => None,
    };
    let at = format!("{t} item");
    w.line(&format!("/// A {t} as an array item."));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line(&format!("try {t}.validate(v)"));
    w.line("var items: [CddlItem] = []");
    let e = to_item(cx, &a.element, "x", &at);
    if flat.is_some() {
        w.line(&format!(
            "for x in v.items {{ items += try Cddl.asArray({}, {}) }}",
            e.s,
            swift_str(&t)
        ));
    } else {
        w.line(&format!(
            "for x in v.items {{ {} }}",
            stmt(e.t, &format!("items.append({})", e.s))
        ));
    }
    w.line(&format!("return {}", tagged(a.tagged, "Cddl.array(items)")));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a {t} from an array item, checking each item's kind."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    w.line(&format!(
        "let all = try Cddl.asArray({}, {})",
        untagged(a.tagged, &t).s,
        swift_str(&t)
    ));
    if let Some(n) = flat {
        w.line(&format!(
            "if all.count % {n} != 0 {{ try Cddl.fail({}, \"a partial group\") }}",
            swift_str(&t)
        ));
        w.line(&format!("var items: [{et}] = []"));
        w.line(&format!(
            "for j in stride(from: 0, to: all.count, by: {n}) {{"
        ));
        let read = from_item(
            cx,
            &a.element,
            &E::n(format!("Cddl.array(Array(all[j..<(j + {n})]))")),
            &at,
        );
        w.line(&format!(
            "    items.append(try Cddl.inGroup(j, {}))",
            read.closure()
        ));
        w.line("}");
    } else {
        w.line(&format!(
            "let items: [{et}] = try Cddl.each(all, {})",
            from_item(cx, &a.element, &E::n("$0"), &at).closure()
        ));
    }
    emit_validated(w, &t, &format!("{t}(items)"));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, &t);
    w.dedent();
    w.line("}");
}

// ── Table ─────────────────────────────────────────────────────────────────────

/// A table (`{ * tstr => uint }`): its entries, in order (key order for
/// dCBOR).
fn emit_table(w: &mut IndentWriter, cx: &Cx, m: &MapDef) {
    let t = cx.type_name(&m.name);
    let kt = cx.swift_type(&m.key_ty);
    let vt = cx.swift_type(&m.val_ty);
    let pair = format!("CddlPair<{kt}, {vt}>");
    doc(
        w,
        m.doc.as_deref(),
        &format!("The {} table: its entries, in order.", m.name),
        m.deprecated,
    );
    w.line(&format!("public struct {t}: Hashable, Sendable {{"));
    w.indent();
    w.line(&format!("public var entries: [{pair}]"));
    w.blank();
    w.line(&format!("public init(_ entries: [{pair}] = []) {{"));
    w.line("    self.entries = entries");
    w.line("}");
    w.blank();
    w.line("/// Checks the entries are within the table's bounds; throws `CddlError` if not.");
    w.line(&format!("public static func validate(_ v: {t}) throws {{"));
    w.indent();
    emit_repeat_check(w, &m.occurrence, "v.entries.count", &t);
    w.dedent();
    w.line("}");
    w.blank();
    let key_at = format!("{t} key");
    let val_at = format!("{t} value");
    w.line(&format!("/// A {t} as a map item; its keys must differ."));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line(&format!("try {t}.validate(v)"));
    w.line("var pairs: [CddlEntry] = []");
    w.line("var seen = Set<[UInt8]>()");
    w.line("for e in v.entries {");
    w.indent();
    let k = to_item(cx, &m.key_ty, "e.key", &key_at);
    w.line(&format!("let key = {}", k.tr()));
    w.line(&format!(
        "if !seen.insert(try Cddl.keyBytes(key)).inserted {{ try Cddl.fail({}, \"duplicate key\") }}",
        swift_str(&t)
    ));
    let x = to_item(cx, &m.val_ty, "e.value", &val_at);
    w.line(&stmt(
        x.t,
        &format!("pairs.append(CddlEntry(key, {}))", x.s),
    ));
    w.dedent();
    w.line("}");
    if cx.opts.dcbor {
        w.line("pairs = try Cddl.sortPairs(pairs)");
    }
    w.line(&format!("return {}", tagged(m.tagged, "Cddl.map(pairs)")));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a {t} from a map item, checking each entry's kinds."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    w.line(&format!("var entries: [{pair}] = []"));
    w.line("var seen = Set<[UInt8]>()");
    w.line(&format!(
        "for p in try Cddl.asPairs({}, {}) {{",
        untagged(m.tagged, &t).s,
        swift_str(&t)
    ));
    w.indent();
    w.line(&format!(
        "if !seen.insert(try Cddl.keyBytes(Cddl.keyItem(p.key))).inserted {{ try Cddl.bad({}, \"duplicate key\", p.key, \"a key not already in the map\") }}",
        swift_str(&t)
    ));
    let k = key_from_item(cx, &m.key_ty, &E::n("p.key"), &key_at);
    w.line(&format!(
        "let k: {kt} = {}",
        step("Cddl.keyStep(p.key)", &k).tr()
    ));
    let x = from_item(cx, &m.val_ty, &E::n("p.value"), &val_at);
    w.line(&format!(
        "let x: {vt} = {}",
        step("Cddl.keyStep(p.key)", &x).tr()
    ));
    w.line("entries.append(CddlPair(k, x))");
    w.dedent();
    w.line("}");
    emit_validated(w, &t, &format!("{t}(entries)"));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, &t);
    w.dedent();
    w.line("}");
}

// ── Alias ─────────────────────────────────────────────────────────────────────

fn emit_alias(w: &mut IndentWriter, cx: &Cx, a: &AliasDef) {
    let t = cx.type_name(&a.name);
    let codec = format!("{t}Codec");
    let ty = cx.swift_type(&a.ty);
    doc(
        w,
        a.doc.as_deref(),
        &format!(
            "A {} value: a plain Swift {ty}; `{codec}` checks, encodes and decodes it.",
            a.name
        ),
        a.deprecated,
    );
    w.line(&format!("public typealias {t} = {ty}"));
    w.blank();
    w.line(&format!("/// Checks, encodes and decodes a {t}."));
    w.line(&format!("public enum {codec} {{"));
    w.indent();
    w.line("/// Checks the value's CDDL constraints; throws `CddlError` if one fails.");
    w.line(&format!("public static func validate(_ v: {t}) throws {{"));
    w.indent();
    emit_checks(w, cx, &a.ty, &a.constraints, "v", &t, "\"\"");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("/// A {t} as an item."));
    w.line(&format!(
        "public static func toItem(_ v: {t}) throws -> CddlItem {{"
    ));
    w.indent();
    w.line(&format!("try {codec}.validate(v)"));
    let e = to_item(cx, &a.ty, "v", &t);
    w.line(&format!("return {}", stmt(e.t, &tagged(a.tagged, &e.s))));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a {t} from an item, checking its kind and constraints."
    ));
    w.line(&format!(
        "public static func fromItem(_ raw: CddlItem) throws -> {t} {{"
    ));
    w.indent();
    let read = from_item(cx, &a.ty, &untagged(a.tagged, &t), &t);
    w.line(&format!("let v: {t} = {}", read.tr()));
    w.line(&format!(
        "return try Cddl.validating(raw, v, {codec}.validate)"
    ));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &t, &t);
    w.dedent();
    w.line("}");
}

// ── Tests ─────────────────────────────────────────────────────────────────────

/// The roundtrip tests: a test class per type. SwiftPM lists a class's tests
/// in one array literal to run them on Linux, which takes the type checker
/// minutes for a class of hundreds (a schema of hundreds of types).
fn emit_tests(cx: &Cx, target: &str) -> String {
    let mut w = IndentWriter::new(4);
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(&format!(
        "// Roundtrip tests: swift test.\n\nimport XCTest\nimport {target}\n"
    ));
    let mut classes = 0;
    for (_, def) in &cx.module.types {
        let tests: Vec<(String, Vec<String>)> = match def {
            TypeDef::Struct(st) => struct_tests(cx, st),
            TypeDef::Enum(e) => enum_tests(cx, e),
            TypeDef::Alias(a) => alias_tests(cx, a),
            TypeDef::Array(a) => array_tests(cx, a),
            TypeDef::Map(m) => table_tests(cx, m),
        };
        if tests.is_empty() {
            continue;
        }
        let t = cx.type_name(def.name());
        w.blank();
        w.line(&format!("final class {t}Tests: XCTestCase {{"));
        w.indent();
        let mut used = HashSet::new();
        for (i, (name, body)) in tests.into_iter().enumerate() {
            let mut method = format!("test{}", to_pascal_case(&name));
            method.retain(|c| c.is_ascii_alphanumeric() || c == '_');
            while !used.insert(method.clone()) {
                method.push('_');
            }
            if i > 0 {
                w.blank();
            }
            w.line(&format!("func {method}() throws {{"));
            w.indent();
            for l in body {
                w.line(&l);
            }
            w.dedent();
            w.line("}");
        }
        w.dedent();
        w.line("}");
        classes += 1;
    }
    if classes == 0 {
        w.blank();
        w.line("final class RoundtripTests: XCTestCase {");
        w.line("    func testNothingToTest() {}");
        w.line("}");
    }
    s.push_str(&w.finish());
    s
}

fn roundtrip(cx: &Cx, name: &str, value: &str) -> Vec<String> {
    let c = cx.qcodec(name);
    let t = cx.qtype(name);
    vec![
        format!("let original: {t} = {value}"),
        format!("XCTAssertEqual(try {c}.decode({c}.encode(original)), original)"),
    ]
}

/// A roundtrip that compares the items written, maps' entries in key order:
/// the value may decode as another value of the same items (an earlier
/// choice alternative that takes it, or a JSON text key that was an integer).
fn roundtrip_encoded(cx: &Cx, name: &str, value: &str) -> Vec<String> {
    let c = cx.qcodec(name);
    let t = cx.qtype(name);
    vec![
        format!("let original: {t} = {value}"),
        format!("let data = try {c}.encode(original)"),
        format!("let back = try {c}.encode({c}.decode(data))"),
        "XCTAssertEqual(try Cddl.encode(Cddl.canonical(Cddl.decode(data))), try Cddl.encode(Cddl.canonical(Cddl.decode(back))))".into(),
    ]
}

fn struct_tests(cx: &Cx, s: &StructDef) -> Vec<(String, Vec<String>)> {
    let c = cx.qcodec(&s.name);
    let mut out = vec![
        (
            "roundtrips default values".into(),
            roundtrip(cx, &s.name, &swift_struct_value(cx, s, false, 0)),
        ),
        (
            "roundtrips explicit values".into(),
            roundtrip(cx, &s.name, &swift_struct_value(cx, s, true, 0)),
        ),
    ];
    // Decoding keeps the order the other entries came in (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() {
        let n = wire_order_names(cx, s);
        let t = cx.qtype(&s.name);
        out.push((
            "keeps its other entries' wire order".into(),
            vec![
                format!("let original: {t} = {}", swift_struct_value(cx, s, true, 0)),
                format!("let decoded = try {c}.decode({c}.encode(original))"),
                format!("XCTAssertEqual(decoded.{o}, original.{o})", o = n.others),
                format!(
                    "XCTAssertEqual(decoded.{}.places.count, decoded.{}.count)",
                    n.order, n.others
                ),
            ],
        ));
    }
    if s.tagged.is_some() && !cx.json() {
        out.push((
            "encodes its CBOR tag".into(),
            vec![
                format!(
                    "let data = try {c}.encode({})",
                    swift_struct_value(cx, s, false, 0)
                ),
                "XCTAssertEqual(data[0] >> 5, 6) // CBOR major type 6: tag".into(),
            ],
        ));
    }
    out
}

fn enum_tests(cx: &Cx, e: &EnumDef) -> Vec<(String, Vec<String>)> {
    let c = cx.qcodec(&e.name);
    let takes_text = e
        .variants
        .iter()
        .any(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr)));
    let cases = case_names(e);
    let mut out = Vec::new();
    for (v, case) in e.variants.iter().zip(&cases) {
        // In JSON a byte string is text, which a tstr variant reads first.
        if cx.json()
            && takes_text
            && has_payload(v)
            && matches!(base_primitive(&v.ty), Some(Primitive::Bstr))
        {
            continue;
        }
        // A value of one alternative may decode as an earlier one that takes
        // it too: the encoding is what must survive.
        let value = swift_variant_value(cx, e, v, 0);
        let body = if enum_form(e) == EnumForm::Cases {
            roundtrip_encoded(cx, &e.name, &value)
        } else {
            roundtrip(cx, &e.name, &value)
        };
        out.push((format!("roundtrips the {case} variant"), body));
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
                format!("Array(\"{other}\".utf8)")
            } else {
                format!("[{other}]")
            };
            out.push((
                "rejects an integer no variant names".into(),
                vec![format!("XCTAssertThrowsError(try {c}.decode({data}))")],
            ));
        }
    }
    out
}

fn alias_tests(cx: &Cx, a: &AliasDef) -> Vec<(String, Vec<String>)> {
    let c = cx.qcodec(&a.name);
    let t = cx.qtype(&a.name);
    let mut out = vec![(
        "roundtrips a valid value".into(),
        roundtrip(
            cx,
            &a.name,
            &swift_value(cx, &a.ty, &Occurrence::Required, &a.constraints, false, 1),
        ),
    )];
    if let Some(bad) = swift_invalid_value(&a.constraints, &a.ty) {
        out.push((
            "rejects a value outside its constraints".into(),
            vec![
                format!("let bad: {t} = {bad}"),
                format!("XCTAssertThrowsError(try {c}.encode(bad))"),
            ],
        ));
    }
    out
}

fn array_tests(cx: &Cx, a: &ArrayDef) -> Vec<(String, Vec<String>)> {
    let t = cx.qtype(&a.name);
    let (min, max) = cddlc_codegen::repeat_bounds(&a.occurrence);
    let item = swift_value(cx, &a.element, &Occurrence::Required, &[], true, 1);
    let n = (min as usize)
        .max(2)
        .min(max.map_or(usize::MAX, |m| m as usize));
    let items = vec![item; n].join(", ");
    let mut out = Vec::new();
    if min == 0 {
        out.push((
            "roundtrips an empty array".into(),
            roundtrip(cx, &a.name, &format!("{t}([])")),
        ));
    }
    out.push((
        "roundtrips items".into(),
        roundtrip(cx, &a.name, &format!("{t}([{items}])")),
    ));
    out
}

fn table_tests(cx: &Cx, m: &MapDef) -> Vec<(String, Vec<String>)> {
    let t = cx.qtype(&m.name);
    let mut out = Vec::new();
    if cddlc_codegen::repeat_bounds(&m.occurrence).0 == 0 {
        out.push((
            "roundtrips an empty table".into(),
            roundtrip(cx, &m.name, &format!("{t}([])")),
        ));
    }
    let value = swift_table_value(cx, m, true, 1);
    let int_keys = matches!(cx.swift_type(&m.key_ty).as_str(), "UInt64" | "Int64");
    out.push((
        "roundtrips entries".into(),
        if cx.json() && !int_keys && cx.swift_type(&m.key_ty) != "String" {
            roundtrip_encoded(cx, &m.name, &value)
        } else {
            roundtrip(cx, &m.name, &value)
        },
    ));
    out
}

/// A table with one entry.
fn swift_table_value(cx: &Cx, m: &MapDef, explicit: bool, depth: usize) -> String {
    let t = cx.qtype(&m.name);
    // Empty where its entry would stop the nesting.
    if depth >= MAX_FIXTURE_DEPTH && cddlc_codegen::repeat_bounds(&m.occurrence).0 == 0 {
        return format!("{t}([])");
    }
    let key = swift_value(
        cx,
        &m.key_ty,
        &Occurrence::Required,
        &[],
        explicit,
        depth + 1,
    );
    let val = swift_value(
        cx,
        &m.val_ty,
        &Occurrence::Required,
        &[],
        explicit,
        depth + 1,
    );
    format!("{t}([CddlPair({key}, {val})])")
}

// ── Test values ───────────────────────────────────────────────────────────────

/// Nesting depth past which a named type's test value is not built further.
const MAX_FIXTURE_DEPTH: usize = 4;

/// What a member left out has: its initializer's default.
const OMITTED: &str = "nil";

fn swift_struct_value(cx: &Cx, s: &StructDef, explicit: bool, depth: usize) -> String {
    let (props, rest_props) = prop_names(s);
    let mut args: Vec<String> = s
        .fields
        .iter()
        .zip(&props)
        .filter_map(|(f, p)| {
            let v = swift_value(
                cx,
                &f.ty,
                &f.occurrence,
                &f.constraints,
                explicit,
                depth + 1,
            );
            (v != OMITTED).then(|| format!("{p}: {v}"))
        })
        .collect();
    // One other entry when explicit or when the map needs one; with several
    // members with computed keys, each gets the entries it needs, with keys
    // the members before it don't take (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() {
        for (n, (r, p)) in s
            .rest
            .iter()
            .chain(&s.more_rests)
            .zip(&rest_props)
            .enumerate()
        {
            let min = cddlc_ir::member_bounds(&r.occurrence).0 as usize;
            let count = if n == 0 && explicit { min.max(1) } else { min };
            let entries: Vec<String> = (0..count)
                .filter_map(|j| {
                    let base = 1000 + 100 * n + j;
                    let k = match &r.key_ty {
                        TypeRef::Primitive(Primitive::Tstr) => {
                            swift_str(&cddlc_codegen::rest_text_key(s, n, j))
                        }
                        _ if rest_text(cx, r) => swift_str(&format!("other-key-{n}-{j}")),
                        TypeRef::Primitive(Primitive::Uint) => base.to_string(),
                        TypeRef::Primitive(Primitive::Int) => format!("-{base}"),
                        TypeRef::Choice(cs) if choice_takes_text(cs) => {
                            format!("Cddl.text({})", swift_str(&format!("other-key-{n}-{j}")))
                        }
                        _ if n == 0 && j == 0 => swift_value(
                            cx,
                            &r.key_ty,
                            &Occurrence::Required,
                            &[],
                            explicit,
                            depth + 1,
                        ),
                        _ => return None,
                    };
                    let v = swift_value(
                        cx,
                        &r.val_ty,
                        &Occurrence::Required,
                        &[],
                        explicit,
                        depth + 1,
                    );
                    Some(format!("CddlPair({k}, {v})"))
                })
                .collect();
            if !entries.is_empty() {
                args.push(format!("{p}: [{}]", entries.join(", ")));
            }
        }
    } else if let (Some(r), Some(p)) = (&s.rest, rest_props.first()) {
        if explicit || matches!(r.occurrence, Occurrence::OneOrMore { .. }) {
            let v = swift_value(
                cx,
                &r.val_ty,
                &Occurrence::Required,
                &[],
                explicit,
                depth + 1,
            );
            let k = if rest_text(cx, r) {
                swift_str("other-key")
            } else if matches!(&r.key_ty, TypeRef::Choice(cs) if choice_takes_text(cs)) {
                format!("Cddl.text({})", swift_str("other-key"))
            } else {
                swift_value(
                    cx,
                    &r.key_ty,
                    &Occurrence::Required,
                    &[],
                    explicit,
                    depth + 1,
                )
            };
            args.push(format!("{p}: [CddlPair({k}, {v})]"));
        }
    }
    format!("{}({})", cx.qtype(&s.name), args.join(", "))
}

fn swift_variant_value(cx: &Cx, e: &EnumDef, v: &EnumVariant, depth: usize) -> String {
    let t = cx.qtype(&e.name);
    let cases = case_names(e);
    let i = e
        .variants
        .iter()
        .position(|x| std::ptr::eq(x, v))
        .unwrap_or(0);
    let c = &cases[i];
    if enum_form(e) != EnumForm::Cases || !has_payload(v) {
        return format!("{t}.{c}");
    }
    format!(
        "{t}.{c}({})",
        swift_value(
            cx,
            &v.ty,
            &Occurrence::Required,
            &[],
            depth <= MAX_FIXTURE_DEPTH,
            depth + 1
        )
    )
}

/// An item of an inline choice's first alternative, where the value is an
/// item.
fn choice_item(ty: &TypeRef) -> String {
    let kind = match base_primitive(ty) {
        Some(Primitive::Uint) => ".uint(42)",
        Some(Primitive::Int) => ".nint(0)",
        Some(p) if is_float(p) => ".float(1.5, width: 64)",
        Some(Primitive::Tstr) => ".text(\"hello\")",
        Some(Primitive::Bool) => ".bool(true)",
        _ => ".null",
    };
    format!("CddlItem({kind})")
}

/// A valid test value: the literal a type is pinned to, a value inside its
/// constraints, or a default or explicit value.
fn swift_value(
    cx: &Cx,
    ty: &TypeRef,
    occ: &Occurrence,
    constraints: &[Constraint],
    explicit: bool,
    depth: usize,
) -> String {
    match occ {
        Occurrence::Optional if !explicit => return OMITTED.into(),
        // As many items as the member needs (`+`: one, `2*3`: two).
        o if o.is_repeated() => {
            let min = cddlc_codegen::repeat_bounds(o).0;
            if min == 0 {
                return "[]".into();
            }
            let item = swift_value(cx, ty, &Occurrence::Required, constraints, explicit, depth);
            let items: Vec<String> = (0..min).map(|_| item.clone()).collect();
            return format!("[{}]", items.join(", "));
        }
        _ => {}
    }
    if let Some(p) = base_primitive(ty) {
        if let Some(l) = constraints.iter().find_map(|c| match c {
            Constraint::Eq(v) if literal_fits(v, p) => swift_literal(v, p),
            _ => None,
        }) {
            return l;
        }
        for c in constraints {
            match (c, p) {
                // `.bits`: every allowed bit set.
                (Constraint::Bits(b), Primitive::Uint) => {
                    return format!("0x{:x}", cddlc_codegen::bits_mask_u64(b))
                }
                (Constraint::Bits(b), Primitive::Bstr) => {
                    return swift_bytes(&cddlc_codegen::bits_mask_bytes(b))
                }
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Bstr,
                ) => return format!("[UInt8](repeating: 0, count: {n})"),
                _ => {}
            }
        }
        // A range's bound, a text's `.size` or `.regexp`.
        if let Some(v) = cddlc_codegen::constrained_sample(p, constraints) {
            return match v {
                cddlc_codegen::SampleValue::Uint(n) => n.to_string(),
                cddlc_codegen::SampleValue::Int(n) => swift_int(n as i128),
                cddlc_codegen::SampleValue::Float(f) => swift_float(f),
                cddlc_codegen::SampleValue::Text(t) => swift_str(&t),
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
            Primitive::Tstr => (if explicit { "\"hello\"" } else { "\"\"" }).into(),
            Primitive::Bstr => (if explicit { "[0x01, 0x02]" } else { "[]" }).into(),
            // An item that isn't a byte string, `[1, "a"]`, or null.
            Primitive::Any => (if explicit {
                "CddlItem(.array([CddlItem(.uint(1)), CddlItem(.text(\"a\"))]))"
            } else {
                "CddlItem(.null)"
            })
            .into(),
            Primitive::Null | Primitive::Undefined => "CddlNull.null".into(),
        },
        TypeRef::Tagged(_, inner) => swift_value(
            cx,
            inner,
            &Occurrence::Required,
            constraints,
            explicit,
            depth,
        ),
        // A choice of a type or null: the type's value. Any other choice is
        // an item.
        TypeRef::Choice(cs) => match or_null(cs) {
            Some(a) => swift_value(cx, a, &Occurrence::Required, &[], explicit, depth),
            None => cs
                .first()
                .map(choice_item)
                .unwrap_or_else(|| "CddlItem(.null)".into()),
        },
        TypeRef::Named(n) => {
            let t = cx.qtype(n);
            match cx.module.get(n) {
                // Where the nesting stops, an array or table is empty: a
                // required one must be there.
                Some(TypeDef::Array(a))
                    if depth > MAX_FIXTURE_DEPTH
                        && cddlc_codegen::repeat_bounds(&a.occurrence).0 == 0 =>
                {
                    format!("{t}([])")
                }
                Some(TypeDef::Map(m))
                    if depth > MAX_FIXTURE_DEPTH
                        && cddlc_codegen::repeat_bounds(&m.occurrence).0 == 0 =>
                {
                    format!("{t}([])")
                }
                // An enum takes a variant that doesn't nest, if it has one.
                Some(TypeDef::Enum(e)) if depth >= MAX_FIXTURE_DEPTH => e
                    .variants
                    .iter()
                    .find(|v| !matches!(v.ty, TypeRef::Named(_)))
                    .or(e.variants.first())
                    .map(|v| swift_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| OMITTED.into()),
                _ if depth > MAX_FIXTURE_DEPTH * 12 => OMITTED.into(),
                // Past the nesting limit, only what's required: a required
                // member must be there.
                Some(TypeDef::Struct(s)) => {
                    swift_struct_value(cx, s, explicit && depth <= MAX_FIXTURE_DEPTH, depth)
                }
                Some(TypeDef::Alias(a)) => swift_value(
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
                    .map(|v| swift_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| OMITTED.into()),
                Some(TypeDef::Array(a)) => {
                    let min = cddlc_codegen::repeat_bounds(&a.occurrence).0;
                    if min == 0 {
                        format!("{t}([])")
                    } else {
                        let item = swift_value(
                            cx,
                            &a.element,
                            &Occurrence::Required,
                            &[],
                            explicit,
                            depth + 1,
                        );
                        format!("{t}([{}])", vec![item; min as usize].join(", "))
                    }
                }
                Some(TypeDef::Map(m)) => swift_table_value(cx, m, explicit, depth),
                None => "CddlItem(.null)".into(),
            }
        }
    }
}

/// A value just outside an alias's constraints, if there is a simple one.
fn swift_invalid_value(constraints: &[Constraint], ty: &TypeRef) -> Option<String> {
    let p = base_primitive(ty)?;
    for c in constraints {
        match (c, p) {
            (Constraint::SizeExact(n), Primitive::Tstr) => {
                return Some(format!("String(repeating: \"a\", count: {})", n + 1))
            }
            (Constraint::SizeExact(n), Primitive::Bstr) => {
                return Some(format!("[UInt8](repeating: 0, count: {})", n + 1))
            }
            (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Int) if *lo > i64::MIN => {
                return Some(swift_int(*lo as i128 - 1))
            }
            (Constraint::ValueRangeUint { min: Some(lo), .. }, Primitive::Uint) if *lo > 0 => {
                return Some((lo - 1).to_string())
            }
            (Constraint::ValueRangeUint { max: Some(hi), .. }, Primitive::Uint)
                if *hi < u64::MAX =>
            {
                return Some((hi + 1).to_string())
            }
            // `.bits`: the lowest bit it doesn't allow.
            (Constraint::Bits(b), Primitive::Uint | Primitive::Bstr) => {
                let Some(bad) = (0u64..64).find(|n| !b.contains(n)) else {
                    continue;
                };
                if *p == Primitive::Uint {
                    return Some(format!("0x{:x}", 1u64 << bad));
                }
                let mut bytes = vec![0u8; bad as usize / 8 + 1];
                bytes[bad as usize / 8] = 1 << (bad % 8);
                return Some(swift_bytes(&bytes));
            }
            _ => {}
        }
    }
    None
}
