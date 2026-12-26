/// Java backend for cddlc: Java SE, or Jakarta EE with `--java-flavor ee`.
///
/// Emits a Maven project:
///   <module>-cbor/
///     pom.xml
///     src/main/java/<pkg>/Cddl.java          ← value model + codec
///     src/main/java/<pkg>/<Type>.java        ← one file per type
///     src/test/java/<pkg>/RoundtripTest.java ← JUnit roundtrip tests
///
/// Structs, arrays and aliases are records; an enum is a Java `enum` when all
/// its variants are literals, otherwise a sealed interface with a record per
/// variant. Every type converts to a format-neutral value (`toRaw` /
/// `fromRaw`), so nested types, tags and JSON's base64url bytes are handled in
/// one place, and the `Cddl` class does the I/O: Jackson for CBOR, Jackson
/// (SE) or Jakarta JSON-P (EE) for JSON.
///
/// Jakarta EE output also carries Bean Validation annotations for the CDDL
/// constraints, and, for JSON, JSON-B serializers that write the same JSON as
/// `encode()`.
mod runtime;

use cddlc_codegen::{
    to_pascal_case, Backend, CodegenError, CodegenOptions, CodegenOutput, GeneratedFile,
    IndentWriter, JavaFlavor,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldDef, IrModule, LiteralValue, MapDef,
    Occurrence, Primitive, StructDef, TypeDef, TypeRef,
};

/// Library versions the generated `pom.xml` pins.
pub mod versions {
    pub const JACKSON: &str = "2.22.4";
    pub const JUNIT: &str = "6.1.3";
    pub const COMPILER_PLUGIN: &str = "3.16.0";
    pub const SUREFIRE_PLUGIN: &str = "3.6.1";
    pub const JAKARTA_VALIDATION: &str = "3.1.1";
    pub const JAKARTA_JSONB: &str = "3.0.4";
    pub const JAKARTA_JSONP: &str = "2.1.3";
    pub const HIBERNATE_VALIDATOR: &str = "9.1.6.Final";
    pub const EXPRESSLY: &str = "6.0.0";
    pub const YASSON: &str = "3.0.5";
    pub const PARSSON: &str = "1.1.9";
}

pub struct JavaBackend;

impl Backend for JavaBackend {
    fn language_name(&self) -> &str {
        "Java"
    }
    fn file_extension(&self) -> &str {
        "java"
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
        cddlc_codegen::check_rest_keys(module, opts, "Java", true)?;
        cddlc_codegen::check_several_rests(module, "Java", opts)?;
        let name = module.name.as_str();
        let dir = format!("{name}-{}", if opts.is_json() { "json" } else { "cbor" });
        let pkg = java_package_name(name, opts.namespace.as_deref());
        let pkg_dir = pkg.replace('.', "/");
        let cx = Cx {
            module,
            opts,
            pkg: &pkg,
        };

        let mut files = vec![
            GeneratedFile {
                path: format!("{dir}/pom.xml"),
                content: emit_pom(&dir, opts),
            },
            GeneratedFile {
                path: format!("{dir}/src/main/java/{pkg_dir}/Cddl.java"),
                content: emit_runtime(&cx),
            },
        ];
        for (_, def) in &module.types {
            let class = java_type_name(def.name());
            files.push(GeneratedFile {
                path: format!("{dir}/src/main/java/{pkg_dir}/{class}.java"),
                content: emit_type_file(&cx, def),
            });
        }
        files.push(GeneratedFile {
            path: format!("{dir}/src/test/java/{pkg_dir}/RoundtripTest.java"),
            content: emit_tests(&cx),
        });
        // Java reads `\u` anywhere, comments too (JLS §3.3): a CDDL line quoted
        // in one (`"D\u{6f}mino"`) mustn't read as an escape (dgtlrift/cddlc#137).
        for f in files.iter_mut().filter(|f| f.path.ends_with(".java")) {
            f.content = cddlc_codegen::java_comment_safe(&f.content);
        }
        Ok(CodegenOutput { files })
    }
}

/// What every emitter needs.
struct Cx<'a> {
    module: &'a IrModule,
    opts: &'a CodegenOptions,
    pkg: &'a str,
}

impl Cx<'_> {
    fn ee(&self) -> bool {
        matches!(self.opts.java_flavor, JavaFlavor::Ee)
    }
    fn json(&self) -> bool {
        self.opts.is_json()
    }
    /// JSON-B serializers: Jakarta EE JSON output.
    fn jsonb(&self) -> bool {
        self.ee() && self.json()
    }
    fn format(&self) -> &'static str {
        if self.json() {
            "JSON"
        } else {
            "CBOR"
        }
    }
}

// ── Names ─────────────────────────────────────────────────────────────────────

const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "try",
    "void",
    "volatile",
    "while",
    "true",
    "false",
    "null",
    "var",
    "yield",
    "record",
    "sealed",
    "permits",
    "non-sealed",
    "exports",
    "module",
    "open",
    "opens",
    "provides",
    "requires",
    "to",
    "transitive",
    "uses",
    "with",
];

/// The Java package: `--namespace` when given, else the module name, each part
/// a lowercase identifier (`simple-values` → `simple_values`).
pub fn java_package_name(module: &str, namespace: Option<&str>) -> String {
    let src = namespace.unwrap_or(module);
    src.split('.')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut s: String = p
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        c.to_ascii_lowercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            if s.starts_with(|c: char| c.is_ascii_digit()) {
                s.insert(0, '_');
            }
            if JAVA_KEYWORDS.contains(&s.as_str()) {
                s.push('_');
            }
            s
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Class names that would hide a `java.lang` or `java.util` type the generated
/// code uses, or the runtime class.
#[rustfmt::skip]
const RESERVED_TYPES: &[&str] = &[
    "ArrayList",
    "Arrays",
    "Boolean",
    "Byte",
    "Cddl",
    "Character",
    "Class",
    "Deprecated",
    "Double",
    "Enum",
    "Exception",
    "Float",
    "IllegalArgumentException",
    "Integer",
    "InteropTest",
    "Iterable",
    "LinkedHashMap",
    "List",
    "Long",
    "Map",
    "Math",
    "Number",
    "Object",
    "Objects",
    "Override",
    "Record",
    "RefApp",
    "RoundtripTest",
    "RuntimeException",
    "Short",
    "String",
    "System",
    "Test",
    "Void",
];

/// The Java class name of a CDDL rule.
pub fn java_type_name(name: &str) -> String {
    let n = to_pascal_case(name);
    if RESERVED_TYPES.contains(&n.as_str()) {
        format!("{n}_")
    } else {
        n
    }
}

/// Member names that would clash with a generated method.
#[rustfmt::skip]
const RESERVED_MEMBERS: &[&str] = &[
    "clone",
    "decode",
    "encode",
    "equals",
    "finalize",
    "fromRaw",
    "getClass",
    "hashCode",
    "kind",
    "notify",
    "notifyAll",
    "that",
    "toRaw",
    "toString",
    "validate",
    "wait",
];

/// The Java name of a struct member (record component): camelCase.
pub fn java_member_name(name: &str) -> String {
    let p = to_pascal_case(name);
    let mut s: String = p
        .chars()
        .take(1)
        .flat_map(|c| c.to_lowercase())
        .chain(p.chars().skip(1))
        .collect();
    if s.is_empty() {
        s = "member".into();
    }
    if JAVA_KEYWORDS.contains(&s.as_str()) || RESERVED_MEMBERS.contains(&s.as_str()) {
        s.push('_');
    }
    s
}

/// The constant of a literal-only enum variant (`Ok` → `OK`).
pub fn java_enum_constant(variant: &str) -> String {
    cddlc_codegen::to_screaming_snake(&to_pascal_case(variant))
}

/// The record of a valued enum's variant, renamed if it would clash with the
/// enum or a reserved name.
pub fn java_variant_record(enum_name: &str, variant: &str) -> String {
    let n = java_type_name(variant);
    if n == java_type_name(enum_name) {
        format!("{n}Variant")
    } else {
        n
    }
}

fn camel(s: &str) -> String {
    let p = to_pascal_case(s);
    p.chars()
        .take(1)
        .flat_map(|c| c.to_lowercase())
        .chain(p.chars().skip(1))
        .collect()
}

/// A Java string literal.
pub fn java_str(s: &str) -> String {
    cddlc_codegen::string_literal(s, cddlc_codegen::StringSyntax::Java)
}

fn java_bytes(b: &[u8]) -> String {
    if b.is_empty() {
        return "new byte[0]".into();
    }
    format!(
        "new byte[] {{{}}}",
        b.iter()
            .map(|x| format!("(byte) 0x{x:02x}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn long_lit(n: i128) -> String {
    if n > i64::MAX as i128 {
        format!("0x{n:x}L")
    } else {
        format!("{n}L")
    }
}

fn header(w: &mut IndentWriter, cx: &Cx) {
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line(&format!(
        "// Format: {}; flavor: {}",
        if cx.json() {
            "JSON (RFC 8259)"
        } else {
            "CBOR (RFC 8949)"
        },
        if cx.ee() { "Jakarta EE" } else { "Java SE" }
    ));
    if cx.opts.dcbor {
        w.line("// Encoding: deterministic (dCBOR)");
    }
    w.blank();
    w.line(&format!("package {};", cx.pkg));
    w.blank();
}

fn emit_javadoc(w: &mut IndentWriter, doc: Option<&str>, fallback: &str) {
    w.line("/**");
    match doc {
        Some(d) if !d.trim().is_empty() => {
            for l in d.lines() {
                let l = l.replace("*/", "*&#47;");
                if l.trim().is_empty() {
                    w.line(" *");
                } else {
                    w.line(&format!(" * {l}"));
                }
            }
        }
        _ => w.line(&format!(" * {fallback}")),
    }
    w.line(" */");
}

// ── pom.xml ───────────────────────────────────────────────────────────────────

fn dep(groups: &mut String, g: &str, a: &str, v: &str, scope: Option<&str>) {
    groups.push_str(&format!("    <dependency>\n      <groupId>{g}</groupId>\n      <artifactId>{a}</artifactId>\n      <version>{v}</version>\n"));
    if let Some(s) = scope {
        groups.push_str(&format!("      <scope>{s}</scope>\n"));
    }
    groups.push_str("    </dependency>\n");
}

fn emit_pom(dir: &str, opts: &CodegenOptions) -> String {
    use versions::*;
    let ee = matches!(opts.java_flavor, JavaFlavor::Ee);
    let mut deps = String::new();
    if opts.is_json() {
        if ee {
            dep(
                &mut deps,
                "jakarta.json",
                "jakarta.json-api",
                JAKARTA_JSONP,
                Some("provided"),
            );
            dep(
                &mut deps,
                "jakarta.json.bind",
                "jakarta.json.bind-api",
                JAKARTA_JSONB,
                Some("provided"),
            );
        } else {
            dep(
                &mut deps,
                "com.fasterxml.jackson.core",
                "jackson-core",
                JACKSON,
                None,
            );
        }
    }
    // CBOR: the runtime reads and writes it itself (dgtlrift/cddlc#181), so
    // no library.
    if ee {
        dep(
            &mut deps,
            "jakarta.validation",
            "jakarta.validation-api",
            JAKARTA_VALIDATION,
            Some("provided"),
        );
        // What an application server provides, for the tests.
        dep(
            &mut deps,
            "org.hibernate.validator",
            "hibernate-validator",
            HIBERNATE_VALIDATOR,
            Some("test"),
        );
        dep(
            &mut deps,
            "org.glassfish.expressly",
            "expressly",
            EXPRESSLY,
            Some("test"),
        );
        if opts.is_json() {
            dep(&mut deps, "org.eclipse", "yasson", YASSON, Some("test"));
            dep(
                &mut deps,
                "org.eclipse.parsson",
                "parsson",
                PARSSON,
                Some("test"),
            );
        }
    }
    dep(
        &mut deps,
        "org.junit.jupiter",
        "junit-jupiter",
        JUNIT,
        Some("test"),
    );

    let mut head = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    head.push_str(&cddlc_codegen::header_text(
        opts,
        cddlc_codegen::CommentStyle::Xml,
    ));
    format!(
        r#"{head}<project xmlns="http://maven.apache.org/POM/4.0.0"
         xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
         xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd">
  <modelVersion>4.0.0</modelVersion>

  <groupId>cddlc.generated</groupId>
  <artifactId>{dir}</artifactId>
  <version>0.1.0</version>
  <packaging>jar</packaging>
  <description>@generated by cddlc ({flavor})</description>

  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>

  <dependencies>
{deps}  </dependencies>

  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>{COMPILER_PLUGIN}</version>
      </plugin>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>{SUREFIRE_PLUGIN}</version>
      </plugin>
    </plugins>
  </build>
</project>
"#,
        flavor = if ee { "Jakarta EE" } else { "Java SE" }
    )
}

// ── Runtime class ─────────────────────────────────────────────────────────────

fn emit_runtime(cx: &Cx) -> String {
    let mut w = IndentWriter::new(4);
    header(&mut w, cx);
    let (codec, imports): (String, &[&str]) = if !cx.json() {
        (
            runtime::CBOR_JACKSON
                .replace("@@DCBOR@@", if cx.opts.dcbor { "true" } else { "false" }),
            runtime::CBOR_JACKSON_IMPORTS,
        )
    } else if cx.ee() {
        (runtime::json_jsonp(), runtime::JSON_JSONP_IMPORTS)
    } else {
        (runtime::json_jackson(), runtime::JSON_JACKSON_IMPORTS)
    };
    let mut all: Vec<&str> = runtime::COMMON_IMPORTS
        .iter()
        .chain(imports.iter())
        .copied()
        .collect();
    all.sort_unstable();
    all.dedup();
    for i in all {
        w.line(&format!("import {i};"));
    }
    w.blank();
    let mut s = w.finish();
    s.push_str(&runtime::COMMON.replace("@@FORMAT@@", cx.format()));
    s.push_str(&codec);
    s
}

// ── Types ─────────────────────────────────────────────────────────────────────

fn java_primitive(p: &Primitive, boxed: bool) -> &'static str {
    match (p, boxed) {
        (Primitive::Bool, false) => "boolean",
        (Primitive::Bool, true) => "Boolean",
        (Primitive::Uint | Primitive::Int, false) => "long",
        (Primitive::Uint | Primitive::Int, true) => "Long",
        (Primitive::Float16 | Primitive::Float32, false) => "float",
        (Primitive::Float16 | Primitive::Float32, true) => "Float",
        (Primitive::Float64 | Primitive::Float, false) => "double",
        (Primitive::Float64 | Primitive::Float, true) => "Double",
        (Primitive::Tstr, _) => "String",
        (Primitive::Bstr, _) => "byte[]",
        // The runtime's raw value of the item (dgtlrift/cddlc#178).
        (Primitive::Any, _) => "Object",
        (Primitive::Null | Primitive::Undefined, _) => "Cddl.Null",
    }
}

/// The Java type of a value; `qual` prefixes named types with the package
/// (inside a sealed enum, where a variant record may share a type's name).
fn java_type(ty: &TypeRef, boxed: bool, qual: Option<&str>) -> String {
    match ty {
        TypeRef::Primitive(p) => java_primitive(p, boxed).to_owned(),
        TypeRef::Named(n) => match qual {
            Some(q) => format!("{q}.{}", java_type_name(n)),
            None => java_type_name(n),
        },
        TypeRef::Tagged(_, inner) => java_type(inner, boxed, qual),
        // One type or `null`: that type, null when it's null (dgtlrift/cddlc#224).
        TypeRef::Choice(cs) if or_null(cs).is_some() => java_type(or_null(cs).unwrap(), true, qual),
        TypeRef::Choice(_) => "Object".into(),
    }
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

fn is_repeated(occ: &Occurrence) -> bool {
    matches!(
        occ,
        Occurrence::ZeroOrMore { .. } | Occurrence::OneOrMore { .. } | Occurrence::Bounded { .. }
    )
}

fn member_type(f: &FieldDef) -> String {
    match &f.occurrence {
        Occurrence::Optional => java_type(&f.ty, true, None),
        o if is_repeated(o) => format!("List<{}>", java_type(&f.ty, true, None)),
        _ => java_type(&f.ty, false, None),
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

fn is_bytes(ty: &TypeRef) -> bool {
    matches!(base_primitive(ty), Some(Primitive::Bstr))
}

/// Whether a Java value of this type may be a `byte[]`: a byte string, or a
/// choice or `any` that may hold one (`payload: bstr / nil`, held as an
/// `Object`), which compares by identity unless its record says otherwise
/// (dgtlrift/cddlc#445).
fn holds_bytes(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Choice(cs) => cs.iter().any(holds_bytes),
        TypeRef::Primitive(Primitive::Any) => true,
        _ => is_bytes(ty),
    }
}

/// Whether a Java value of this type is a reference that must not be null.
fn is_reference(ty: &TypeRef) -> bool {
    // A type-or-null choice may be null (dgtlrift/cddlc#224).
    if matches!(ty, TypeRef::Choice(cs) if or_null(cs).is_some()) {
        return false;
    }
    match base_primitive(ty) {
        Some(p) => matches!(
            p,
            Primitive::Tstr | Primitive::Bstr | Primitive::Null | Primitive::Undefined
        ),
        None => true,
    }
}

/// A Java expression for `expr`'s raw value.
fn to_raw(ty: &TypeRef, expr: &str) -> String {
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => format!("Cddl.uint({expr})"),
            Primitive::Int => format!("Cddl.integer({expr})"),
            Primitive::Float16 => format!("Cddl.f16({expr})"),
            Primitive::Float32 => format!("Cddl.f32({expr})"),
            Primitive::Float64 | Primitive::Float => format!("Cddl.f64({expr})"),
            Primitive::Bool => format!("Cddl.bool({expr})"),
            Primitive::Tstr => expr.to_owned(),
            Primitive::Bstr => format!("Cddl.bytes({expr})"),
            // Already the raw value (dgtlrift/cddlc#178).
            Primitive::Any => expr.to_owned(),
            Primitive::Null | Primitive::Undefined => "null".into(),
        },
        TypeRef::Named(_) => format!("{expr}.toRaw()"),
        TypeRef::Tagged(tag, inner) => format!("Cddl.tag({}L, {})", tag.0, to_raw(inner, expr)),
        TypeRef::Choice(cs) if or_null(cs).is_some() => {
            format!(
                "({expr} == null ? null : {})",
                to_raw(or_null(cs).unwrap(), expr)
            )
        }
        TypeRef::Choice(cs) if cs.iter().all(|c| matches!(c, TypeRef::Primitive(_))) => {
            format!("Cddl.choiceToRaw({expr})")
        }
        // A choice of named and primitive types: a named type's value is
        // its class's, the others as above (RFC 8727's choice of maps).
        TypeRef::Choice(cs) if is_named_choice(cs) => {
            let mut out = format!("Cddl.choiceToRaw({expr})");
            for c in cs.iter().rev() {
                if let TypeRef::Named(n) = c {
                    let class = java_type_name(n);
                    out =
                        format!("({expr} instanceof {class} ? (({class}) {expr}).toRaw() : {out})");
                }
            }
            out
        }
        TypeRef::Choice(_) => expr.to_owned(),
    }
}

/// A choice of named and primitive types, with a named one.
fn is_named_choice(cs: &[TypeRef]) -> bool {
    cs.iter().any(|c| matches!(c, TypeRef::Named(_)))
        && cs
            .iter()
            .all(|c| matches!(c, TypeRef::Named(_) | TypeRef::Primitive(_)))
}

/// A Java expression reading the raw `raw` as a value of `ty`, its type checked.
fn from_raw(ty: &TypeRef, raw: &str, at: &str, qual: Option<&str>) -> String {
    let at_lit = java_str(at);
    match ty {
        // The raw value as the runtime read it (dgtlrift/cddlc#178).
        TypeRef::Primitive(Primitive::Any) => raw.to_owned(),
        TypeRef::Primitive(p) => {
            let f = match p {
                Primitive::Any => unreachable!(),
                Primitive::Uint => "asUint",
                Primitive::Int => "asInt",
                Primitive::Float16 | Primitive::Float32 => "asFloat32",
                Primitive::Float64 | Primitive::Float => "asFloat64",
                Primitive::Bool => "asBool",
                Primitive::Tstr => "asText",
                Primitive::Bstr => "asBytes",
                Primitive::Null | Primitive::Undefined => "asNull",
            };
            format!("Cddl.{f}({raw}, {at_lit})")
        }
        TypeRef::Named(_) => format!("{}.fromRaw({raw})", java_type(ty, false, qual)),
        TypeRef::Tagged(tag, inner) => from_raw(
            inner,
            &format!("Cddl.untag({raw}, {}L, {at_lit})", tag.0),
            at,
            qual,
        ),
        // A choice of primitives: each alternative's reader, in order.
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "({raw} == null ? null : {})",
            from_raw(or_null(cs).unwrap(), raw, at, qual)
        ),
        TypeRef::Choice(cs)
            if is_named_choice(cs) || cs.iter().all(|c| matches!(c, TypeRef::Primitive(_))) =>
        {
            let alts: Vec<String> = cs
                .iter()
                .map(|c| match c {
                    // A uint is an Object here, not a long's bits: one above
                    // Long.MAX_VALUE is a BigInteger, written back unsigned
                    // (it was written as a negative int).
                    TypeRef::Primitive(Primitive::Uint) => {
                        format!("r -> Cddl.uint({})", from_raw(c, "r", at, qual))
                    }
                    _ => format!("r -> {}", from_raw(c, "r", at, qual)),
                })
                .collect();
            format!("Cddl.choice({raw}, {at_lit}, {})", alts.join(", "))
        }
        TypeRef::Choice(_) => raw.to_owned(),
    }
}

// ── Constraints ───────────────────────────────────────────────────────────────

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
        LiteralValue::Bytes(_) => matches!(p, Primitive::Bstr | Primitive::Any),
        LiteralValue::Null => false,
    }
}

/// A Java literal of primitive `p`.
fn java_literal(v: &LiteralValue, p: &Primitive) -> Option<String> {
    Some(match v {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Text(s) => java_str(s),
        LiteralValue::Uint(n) if is_float(p) => format!(
            "{n}.0{}",
            if matches!(p, Primitive::Float16 | Primitive::Float32) {
                "f"
            } else {
                ""
            }
        ),
        LiteralValue::Int(n) if is_float(p) => format!(
            "{n}.0{}",
            if matches!(p, Primitive::Float16 | Primitive::Float32) {
                "f"
            } else {
                ""
            }
        ),
        LiteralValue::Uint(n) => long_lit(*n as i128),
        LiteralValue::Int(n) => long_lit(*n as i128),
        LiteralValue::Float(f) if matches!(p, Primitive::Float16 | Primitive::Float32) => {
            format!("{f:?}f")
        }
        LiteralValue::Float(f) => format!("{f:?}"),
        LiteralValue::Bytes(b) => java_bytes(b),
        LiteralValue::Null => return None,
    })
}

/// A Java boolean expression that holds when `x` (a value of primitive `p`)
/// meets the constraint, or `None` when it does not apply.
fn java_check(c: &Constraint, p: &Primitive, x: &str) -> Option<String> {
    let len = match p {
        Primitive::Tstr => Some(format!("Cddl.utf8Length({x})")),
        Primitive::Bstr => Some(format!("{x}.length")),
        _ => None,
    };
    let is_uint = matches!(p, Primitive::Uint);
    let numeric = matches!(p, Primitive::Uint | Primitive::Int) || is_float(p);
    // Unsigned comparison for uint, which a long holds as its bit pattern.
    let cmp = |op: &str, bound: i128| -> String {
        if is_uint {
            format!("Long.compareUnsigned({x}, {}) {op} 0", long_lit(bound))
        } else if is_float(p) {
            format!("{x} {op} {bound}")
        } else {
            format!("{x} {op} {}", long_lit(bound))
        }
    };
    let join = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join(" && "));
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
            let le = if *inclusive { "<=" } else { "<" };
            let mut parts = Vec::new();
            if let Some(lo) = min.filter(|lo| !(is_uint && *lo <= 0)) {
                parts.push(cmp(">=", lo as i128));
            }
            // No uint is at or below a negative upper bound.
            match max {
                Some(hi) if is_uint && *hi < 0 => return Some("false".into()),
                Some(hi) => parts.push(cmp(le, *hi as i128)),
                None => {}
            }
            join(parts)
        }
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } if numeric => {
            let le = if *inclusive { "<=" } else { "<" };
            let mut parts = Vec::new();
            // No long reaches a lower bound past its range; every long is below such
            // an upper bound.
            if min.is_some_and(|lo| matches!(p, Primitive::Int) && lo > i64::MAX as u64) {
                return Some("false".into());
            }
            if let Some(lo) = min.filter(|lo| *lo > 0) {
                parts.push(cmp(">=", lo as i128));
            }
            if let Some(hi) = max.filter(|hi| is_uint || is_float(p) || *hi <= i64::MAX as u64) {
                parts.push(cmp(le, hi as i128));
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
                parts.push(format!("{x} {ge} {lo:?}"));
            }
            if let Some(hi) = max {
                parts.push(format!("{x} {le} {hi:?}"));
            }
            join(parts)
        }
        Constraint::Eq(v) | Constraint::Ne(v) if literal_fits(v, p) => {
            let lit = java_literal(v, p)?;
            let eq = match v {
                LiteralValue::Text(_) => format!("{lit}.equals({x})"),
                LiteralValue::Bytes(_) => format!("java.util.Arrays.equals({x}, {lit})"),
                _ => format!("{x} == {lit}"),
            };
            Some(if matches!(c, Constraint::Ne(_)) {
                format!("!({eq})")
            } else {
                eq
            })
        }
        Constraint::Regexp { pattern, .. } if matches!(p, Primitive::Tstr) => {
            Some(format!("{x}.matches({})", java_str(pattern)))
        }
        // `.bits` (dgtlrift/cddlc#107): no bit outside the mask is set.
        Constraint::Bits(bits) if is_uint => Some(format!(
            "({x} & ~{}) == 0L",
            long_lit(cddlc_codegen::bits_mask_u64(bits) as i128)
        )),
        Constraint::Bits(bits) if matches!(p, Primitive::Bstr) => {
            let m = cddlc_codegen::bits_mask_bytes(bits);
            let ints = m
                .iter()
                .map(|b| format!("{b:#04x}"))
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!(
                "java.util.stream.IntStream.range(0, {x}.length).allMatch(i -> ({x}[i] & ~(i < {n} ? new int[] {{ {ints} }}[i] : 0) & 0xff) == 0)",
                n = m.len(),
            ))
        }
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
        Constraint::Regexp { pattern, .. } => format!("must match {pattern}"),
        _ => "constraint violated".into(),
    }
}

fn literal_text(v: &LiteralValue) -> String {
    match v {
        LiteralValue::Text(s) => format!("{s_lit}", s_lit = q_lit(&s)),
        LiteralValue::Bytes(b) => format!(
            "h'{}'",
            b.iter().map(|x| format!("{x:02x}")).collect::<String>()
        ),
        LiteralValue::Null => "nil".into(),
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Uint(n) => n.to_string(),
        LiteralValue::Int(n) => n.to_string(),
        LiteralValue::Float(f) => f.to_string(),
    }
}

fn emit_checks(
    w: &mut IndentWriter,
    ty: &TypeRef,
    constraints: &[Constraint],
    x: &str,
    step: &str,
) {
    let Some(p) = base_primitive(ty) else { return };
    for c in constraints {
        if let Some(check) = java_check(c, p, x) {
            // At the member, with the value it holds (dgtlrift/cddlc#164).
            w.line(&format!(
                "if (!({check})) throw Cddl.violated({}, {}, {x});",
                java_str(step),
                java_str(&describe(c))
            ));
        }
    }
}

fn has_checks(ty: &TypeRef, constraints: &[Constraint]) -> bool {
    base_primitive(ty).is_some_and(|p| constraints.iter().any(|c| java_check(c, p, "x").is_some()))
}

// ── Jakarta EE annotations ────────────────────────────────────────────────────

const BV: &str = "jakarta.validation.constraints";

/// The Bean Validation annotations of a CDDL constraint on a value of `p`.
fn constraint_annotations(c: &Constraint, p: &Primitive) -> Vec<String> {
    let text_or_bytes = matches!(p, Primitive::Tstr | Primitive::Bstr);
    let int_like = matches!(p, Primitive::Uint | Primitive::Int);
    let fits = |n: i128| n >= i64::MIN as i128 && n <= i64::MAX as i128;
    let min_max = |lo: Option<i128>, hi: Option<i128>, inclusive: bool| -> Vec<String> {
        let mut out = Vec::new();
        if let Some(lo) = lo.filter(|lo| fits(*lo) && !(matches!(p, Primitive::Uint) && *lo <= 0)) {
            out.push(format!("@{BV}.Min({lo}L)"));
        }
        if let Some(hi) = hi
            .map(|h| if inclusive { h } else { h - 1 })
            .filter(|h| fits(*h))
        {
            out.push(format!("@{BV}.Max({hi}L)"));
        }
        out
    };
    match c {
        Constraint::SizeExact(n) if text_or_bytes => {
            vec![format!("@{BV}.Size(min = {n}, max = {n})")]
        }
        Constraint::SizeRange { min, max } if text_or_bytes => {
            let mut args = Vec::new();
            if let Some(lo) = min {
                args.push(format!("min = {lo}"));
            }
            if let Some(hi) = max {
                args.push(format!("max = {hi}"));
            }
            if args.is_empty() {
                vec![]
            } else {
                vec![format!("@{BV}.Size({})", args.join(", "))]
            }
        }
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } if int_like => min_max(min.map(i128::from), max.map(i128::from), *inclusive),
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } if int_like => min_max(min.map(i128::from), max.map(i128::from), *inclusive),
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } if is_float(p) => decimal_bounds(
            min.map(|v| v.to_string()),
            max.map(|v| v.to_string()),
            *inclusive,
        ),
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } if is_float(p) => decimal_bounds(
            min.map(|v| v.to_string()),
            max.map(|v| v.to_string()),
            *inclusive,
        ),
        Constraint::ValueRangeF64 {
            min,
            max,
            min_inclusive,
            max_inclusive,
        } if is_float(p) => float_decimal_bounds(*min, *max, *min_inclusive, *max_inclusive),
        Constraint::Eq(LiteralValue::Bool(true)) if matches!(p, Primitive::Bool) => {
            vec![format!("@{BV}.AssertTrue")]
        }
        Constraint::Eq(LiteralValue::Bool(false)) if matches!(p, Primitive::Bool) => {
            vec![format!("@{BV}.AssertFalse")]
        }
        Constraint::Eq(LiteralValue::Text(t)) if matches!(p, Primitive::Tstr) => vec![format!(
            "@{BV}.Pattern(regexp = {})",
            java_str(&regex_quote(t))
        )],
        Constraint::Eq(LiteralValue::Uint(n)) if int_like => {
            min_max(Some(*n as i128), Some(*n as i128), true)
        }
        Constraint::Eq(LiteralValue::Int(n)) if int_like => {
            min_max(Some(*n as i128), Some(*n as i128), true)
        }
        Constraint::Regexp { pattern, .. } if matches!(p, Primitive::Tstr) => {
            vec![format!("@{BV}.Pattern(regexp = {})", java_str(pattern))]
        }
        _ => vec![],
    }
}

fn decimal_bounds(min: Option<String>, max: Option<String>, inclusive: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(lo) = min {
        out.push(format!("@{BV}.DecimalMin({})", java_str(&lo)));
    }
    if let Some(hi) = max {
        out.push(format!(
            "@{BV}.DecimalMax(value = {}, inclusive = {inclusive})",
            java_str(&hi)
        ));
    }
    out
}

/// A float range's Bean Validation bounds: either can be exclusive
/// (dgtlrift/cddlc#360).
fn float_decimal_bounds(
    min: Option<f64>,
    max: Option<f64>,
    min_inclusive: bool,
    max_inclusive: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(lo) = min {
        out.push(format!(
            "@{BV}.DecimalMin(value = {}, inclusive = {min_inclusive})",
            java_str(&format!("{lo:?}"))
        ));
    }
    if let Some(hi) = max {
        out.push(format!(
            "@{BV}.DecimalMax(value = {}, inclusive = {max_inclusive})",
            java_str(&format!("{hi:?}"))
        ));
    }
    out
}

/// A literal as a Java regex matching exactly it.
fn regex_quote(s: &str) -> String {
    format!("\\Q{}\\E", s.replace("\\E", "\\E\\\\E\\Q"))
}

/// The annotations of a record component (Jakarta EE only).
fn component_annotations(
    cx: &Cx,
    ty: &TypeRef,
    occ: &Occurrence,
    constraints: &[Constraint],
) -> String {
    if !cx.ee() {
        return String::new();
    }
    let mut out = Vec::new();
    let required = !matches!(occ, Occurrence::Optional);
    if required && (is_reference(ty) || is_repeated(occ)) {
        out.push(format!("@{BV}.NotNull"));
    }
    if matches!(ty, TypeRef::Named(_)) {
        out.push("@jakarta.validation.Valid".into());
    }
    if let (Some(p), false) = (base_primitive(ty), is_repeated(occ)) {
        for c in constraints {
            out.extend(constraint_annotations(c, p));
        }
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("{} ", out.join(" "))
    }
}

/// JSON-B annotations naming a type's codec (Jakarta EE JSON only).
fn jsonb_annotations(w: &mut IndentWriter, cx: &Cx, codec_owner: &str) {
    if cx.jsonb() {
        w.line(&format!(
            "@jakarta.json.bind.annotation.JsonbTypeSerializer({codec_owner}.JsonbCodec.class)"
        ));
        w.line(&format!(
            "@jakarta.json.bind.annotation.JsonbTypeDeserializer({codec_owner}.JsonbCodec.class)"
        ));
    }
}

/// JSON-B annotation for a Java `enum`: Yasson reads enums by constant name and
/// ignores a type-level deserializer, but honours an adapter.
fn jsonb_enum_annotation(w: &mut IndentWriter, cx: &Cx, class: &str) {
    if cx.jsonb() {
        w.line(&format!(
            "@jakarta.json.bind.annotation.JsonbTypeAdapter({class}.JsonbAdapter.class)"
        ));
    }
}

/// The JSON-B adapter of a Java `enum`: to and from the JSON-P value encode/decode write.
fn emit_jsonb_enum_adapter(w: &mut IndentWriter, cx: &Cx, class: &str) {
    if !cx.jsonb() {
        return;
    }
    w.blank();
    w.line(
        "/** JSON-B support: writes and reads the same JSON as {@code encode} / {@code decode}. */",
    );
    w.line(&format!("public static final class JsonbAdapter implements jakarta.json.bind.adapter.JsonbAdapter<{class}, jakarta.json.JsonValue> {{"));
    w.indent();
    w.line("@Override");
    w.line(&format!(
        "public jakarta.json.JsonValue adaptToJson({class} value) {{"
    ));
    w.line("    return Cddl.toJson(value.toRaw());");
    w.line("}");
    w.blank();
    w.line("@Override");
    w.line(&format!(
        "public {class} adaptFromJson(jakarta.json.JsonValue value) {{"
    ));
    w.line(&format!(
        "    return {class}.fromRaw(Cddl.fromJson(value));"
    ));
    w.line("}");
    w.dedent();
    w.line("}");
}

/// The JSON-B codec class: it writes and reads the same JSON as encode/decode.
fn emit_jsonb_codec(w: &mut IndentWriter, cx: &Cx, class: &str) {
    if !cx.jsonb() {
        return;
    }
    w.blank();
    w.line(
        "/** JSON-B support: writes and reads the same JSON as {@code encode} / {@code decode}. */",
    );
    w.line(&format!("public static final class JsonbCodec implements jakarta.json.bind.serializer.JsonbSerializer<{class}>, jakarta.json.bind.serializer.JsonbDeserializer<{class}> {{"));
    w.indent();
    w.line("@Override");
    w.line(&format!("public void serialize({class} value, jakarta.json.stream.JsonGenerator generator, jakarta.json.bind.serializer.SerializationContext ctx) {{"));
    w.line("    generator.write(Cddl.toJson(value.toRaw()));");
    w.line("}");
    w.blank();
    w.line("@Override");
    w.line(&format!("public {class} deserialize(jakarta.json.stream.JsonParser parser, jakarta.json.bind.serializer.DeserializationContext ctx, java.lang.reflect.Type type) {{"));
    w.line(&format!(
        "    return {class}.fromRaw(Cddl.fromJson(parser.getValue()));"
    ));
    w.line("}");
    w.dedent();
    w.line("}");
}

// ── Type files ────────────────────────────────────────────────────────────────

fn emit_type_file(cx: &Cx, def: &TypeDef) -> String {
    let mut w = IndentWriter::new(4);
    header(&mut w, cx);
    w.line("import java.util.ArrayList;");
    w.line("import java.util.LinkedHashMap;");
    w.line("import java.util.List;");
    w.line("import java.util.Map;");
    w.blank();
    match def {
        TypeDef::Struct(s) => emit_struct(&mut w, cx, s),
        TypeDef::Enum(e) if e.variants.iter().all(|v| !has_payload(v)) => {
            emit_literal_enum(&mut w, cx, e)
        }
        TypeDef::Enum(e) => emit_sealed_enum(&mut w, cx, e),
        TypeDef::Array(a) => emit_array(&mut w, cx, a),
        TypeDef::Alias(a) => emit_alias(&mut w, cx, a),
        TypeDef::Map(m) => emit_table(&mut w, cx, m),
    }
    w.finish()
}

/// `encode` / `decode`, shared by every class.
fn emit_encode_decode(w: &mut IndentWriter, cx: &Cx, class: &str, is_static_ctx: bool) {
    let f = cx.format();
    w.blank();
    w.line(&format!("/** Encodes this value as {f}; throws {{@link IllegalArgumentException}} if a constraint fails. */"));
    if is_static_ctx {
        w.line("default byte[] encode() {");
    } else {
        w.line("public byte[] encode() {");
    }
    w.line("    return Cddl.encode(toRaw());");
    w.line("}");
    w.blank();
    w.line(&format!("/** Decodes a {class} from {f}; throws {{@link IllegalArgumentException}} on invalid input. */"));
    w.line(&format!(
        "{}static {class} decode(byte[] data) {{",
        if is_static_ctx { "" } else { "public " }
    ));
    // A failure says where and why (dgtlrift/cddlc#164).
    w.line(&format!(
        "    return Cddl.decodeAs(data, {class}::fromRaw);"
    ));
    w.line("}");
}

/// `equals` / `hashCode` for a record holding byte strings, which compare by
/// content rather than identity.
fn emit_content_equality(w: &mut IndentWriter, class: &str, members: &[String]) {
    w.blank();
    w.line("@Override");
    w.line("public boolean equals(Object o) {");
    let mut cond = format!("o instanceof {class} that");
    for m in members {
        cond.push_str(&format!(" && Cddl.eq(this.{m}, that.{m})"));
    }
    w.line(&format!("    return {cond};"));
    w.line("}");
    w.blank();
    w.line("@Override");
    w.line("public int hashCode() {");
    let hs: Vec<String> = members
        .iter()
        .map(|m| format!("Cddl.hash(this.{m})"))
        .collect();
    w.line(&format!(
        "    return java.util.Objects.hash({});",
        hs.join(", ")
    ));
    w.line("}");
}

fn struct_fields<'a>(s: &'a StructDef, cx: &Cx) -> Vec<&'a FieldDef> {
    let mut fs: Vec<_> = s.fields.iter().collect();
    if cx.opts.dcbor {
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
    }
    fs
}

/// Whether a map's other entries have text keys, rather than integers or a
/// choice (dgtlrift/cddlc#181).
fn rest_text(cx: &Cx, r: &cddlc_ir::MapRest) -> bool {
    cddlc_codegen::rest_keys_are_text(r, cx.module)
}

/// The Java type of a map's other entries' keys: `String` for text, else the
/// key type's own (`Long`, `Label`).
fn rest_key_type(cx: &Cx, r: &cddlc_ir::MapRest) -> String {
    if rest_text(cx, r) {
        "String".into()
    } else {
        java_type(&r.key_ty, true, None)
    }
}

/// Whether constraints let an integer be only negative (`nint`).
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { min: None, max: Some(m), .. } if *m < 0))
}

/// The named members' keys, as Java list items: texts (`"a"`) and integers (`1L`).
fn named_keys(cx: &Cx, fields: &[cddlc_ir::FieldDef]) -> (String, String) {
    let mut texts = Vec::new();
    let mut ints = Vec::new();
    for f in fields {
        match &f.key {
            // JSON's keys are all text (dgtlrift/cddlc#136).
            k if cx.json() => texts.push(java_str(&cddlc_codegen::field_key_json(k))),
            cddlc_ir::FieldKey::Text(t) => texts.push(java_str(t)),
            cddlc_ir::FieldKey::Int(i) => ints.push(format!("{i}L")),
            cddlc_ir::FieldKey::Uint(u) => ints.push(format!("{}L", *u as i64)),
        }
    }
    (texts.join(", "), ints.join(", "))
}

/// A Java test that a key's raw value (`raw`) is a named member's key, by type.
fn named_key_test(cx: &Cx, fields: &[cddlc_ir::FieldDef], raw: &str) -> String {
    let (texts, ints) = named_keys(cx, fields);
    format!("Cddl.isNamedKey({raw}, List.<String>of({texts}), List.<Long>of({ints}))")
}

fn emit_struct(w: &mut IndentWriter, cx: &Cx, s: &StructDef) {
    let class = java_type_name(&s.name);
    emit_javadoc(w, s.doc.as_deref(), &format!("The {} map.", s.name));
    if s.deprecated {
        w.line("@Deprecated");
    }
    jsonb_annotations(w, cx, &class);
    // The record's components: the members, then the map's other entries
    // (dgtlrift/cddlc#82).
    let mut components: Vec<String> = s
        .fields
        .iter()
        .map(|f| {
            let ann = component_annotations(cx, &f.ty, &f.occurrence, &f.constraints);
            format!("{ann}{} {}", member_type(f), java_member_name(&f.name))
        })
        .collect();
    for r in s.rest.iter().chain(&s.more_rests) {
        let ann = if cx.ee() {
            format!("@{BV}.NotNull ")
        } else {
            String::new()
        };
        components.push(format!(
            "{ann}Map<{}, {}> {}",
            rest_key_type(cx, r),
            java_type(&r.val_ty, true, None),
            java_member_name(&r.name)
        ));
    }
    let wire = (!s.more_rests.is_empty()).then(|| wire_order_names(cx, s));
    if let Some(n) = &wire {
        components.push(format!("List<{}> {}", n.key, n.field));
    }
    if components.is_empty() {
        w.line(&format!("public record {class}() {{"));
    } else {
        w.line(&format!("public record {class}("));
        w.indent();
        w.indent();
        let n = components.len();
        for (i, c) in components.iter().enumerate() {
            let sep = if i + 1 < n { "," } else { ") {" };
            w.line(&format!("{c}{sep}"));
        }
        w.dedent();
        w.dedent();
    }
    w.indent();

    // validate
    w.line("/** Checks the CDDL constraints on every member; throws {@link IllegalArgumentException}. */");
    w.line("public void validate() {");
    w.indent();
    for (fi, f) in s.fields.iter().enumerate() {
        let m = format!("this.{}", java_member_name(&f.name));
        let at = format!("{class}.{}", f.name);
        // A broken constraint is at the member: its key, or a record's index.
        let step = if s.encoding == cddlc_ir::StructEncoding::Array {
            format!("[{fi}]")
        } else {
            cddlc_codegen::describe::path_step(&f.key, false)
        };
        match &f.occurrence {
            Occurrence::Optional => {
                if has_checks(&f.ty, &f.constraints) {
                    w.line(&format!("if ({m} != null) {{"));
                    w.indent();
                    emit_checks(w, &f.ty, &f.constraints, &m, &step);
                    w.dedent();
                    w.line("}");
                }
            }
            o if is_repeated(o) => {
                w.line(&format!(
                    "if ({m} == null) throw Cddl.invalid({}, \"missing\");",
                    java_str(&at)
                ));
            }
            _ => {
                if is_reference(&f.ty) {
                    w.line(&format!(
                        "if ({m} == null) throw Cddl.invalid({}, \"missing\");",
                        java_str(&at)
                    ));
                }
                emit_checks(w, &f.ty, &f.constraints, &m, &step);
            }
        }
    }
    for r in s.rest.iter().chain(&s.more_rests) {
        let m = format!("this.{}", java_member_name(&r.name));
        let at = java_str(&format!("{class}.{}", r.name));
        w.line(&format!(
            "if ({m} == null) throw Cddl.invalid({at}, \"missing\");"
        ));
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| java_str(&cddlc_codegen::field_key_json(&f.key)))
            .collect();
        w.line(&format!(
            "for (Map.Entry<{}, {}> e : {m}.entrySet()) {{",
            rest_key_type(cx, r),
            java_type(&r.val_ty, true, None)
        ));
        w.line(&format!("    if (e.getKey() == null || e.getValue() == null) throw Cddl.invalid({at}, \"null entry\");"));
        if !rest_text(cx, r) {
            // Keys of their own type: a named member's key by type, `1` or
            // `"a"` (dgtlrift/cddlc#181).
            w.line(&format!(
                "    if ({}) throw Cddl.invalid({at}, \"other entry \" + e.getKey() + \" is a named member's key\");",
                named_key_test(cx, &s.fields, &to_raw(&r.key_ty, "e.getKey()"))
            ));
        } else if !named.is_empty() {
            w.line(&format!(
                "    if (List.of({}).contains(e.getKey())) throw Cddl.invalid({at}, \"other entry \" + e.getKey() + \" is a named member's key\");",
                named.join(", ")
            ));
        }
        w.line("}");
    }
    w.dedent();
    w.line("}");
    w.blank();

    if wire.is_some() {
        emit_wire_order_constructor(w, cx, s, &class);
    }
    if s.encoding == cddlc_ir::StructEncoding::Array {
        emit_record_raw(w, s, &class);
    } else {
        emit_map_raw(w, cx, s, &class);
    }
    emit_encode_decode(w, cx, &class, false);

    let byte_members: Vec<String> = s
        .fields
        .iter()
        .map(|f| java_member_name(&f.name))
        .chain(
            s.rest
                .iter()
                .chain(&s.more_rests)
                .map(|r| java_member_name(&r.name)),
        )
        .collect();
    // The wire order takes no part in equality (dgtlrift/cddlc#136).
    if s.fields.iter().any(|f| holds_bytes(&f.ty)) || wire.is_some() {
        emit_content_equality(w, &class, &byte_members);
    }
    if let Some(n) = &wire {
        emit_wire_order(w, cx, s, n);
    }
    emit_jsonb_codec(w, cx, &class);
    w.dedent();
    w.line("}");
}

/// The names a map with several computed members gets for walking its other
/// entries in wire order (dgtlrift/cddlc#136): its nested entry and
/// member-and-key records, the order component and the method; each with a
/// `cddlc` prefix if the schema takes it.
struct WireOrderNames {
    entry: String,
    key: String,
    field: String,
    method: String,
}

fn wire_order_names(cx: &Cx, s: &StructDef) -> WireOrderNames {
    let type_taken = |n: &str| cx.module.types.keys().any(|t| java_type_name(t) == n);
    let member_taken = |n: &str| {
        s.fields
            .iter()
            .map(|f| java_member_name(&f.name))
            .chain(
                s.rest
                    .iter()
                    .chain(&s.more_rests)
                    .map(|r| java_member_name(&r.name)),
            )
            .any(|m| m == n)
    };
    let ty = |n: &str| {
        if type_taken(n) {
            format!("Cddlc{n}")
        } else {
            n.to_string()
        }
    };
    let member = |n: &str| {
        if member_taken(n) {
            format!("cddlc{}", to_pascal_case(n))
        } else {
            n.to_string()
        }
    };
    WireOrderNames {
        entry: ty("Other"),
        key: ty("OtherKey"),
        field: member("otherOrder"),
        method: member("others"),
    }
}

/// A constructor without the wire order, which a value built in code
/// doesn't have (dgtlrift/cddlc#136).
fn emit_wire_order_constructor(w: &mut IndentWriter, cx: &Cx, s: &StructDef, class: &str) {
    let mut params: Vec<String> = s
        .fields
        .iter()
        .map(|f| format!("{} {}", member_type(f), java_member_name(&f.name)))
        .collect();
    let mut args: Vec<String> = s.fields.iter().map(|f| java_member_name(&f.name)).collect();
    for r in s.rest.iter().chain(&s.more_rests) {
        params.push(format!(
            "Map<{}, {}> {}",
            rest_key_type(cx, r),
            java_type(&r.val_ty, true, None),
            java_member_name(&r.name)
        ));
        args.push(java_member_name(&r.name));
    }
    args.push("List.of()".into());
    w.line(&format!(
        "/** A {class} with no recorded wire order, as one built in code. */"
    ));
    w.line(&format!("public {class}({}) {{", params.join(", ")));
    w.line(&format!("    this({});", args.join(", ")));
    w.line("}");
    w.blank();
}

/// A map with several computed members' records and method for walking its
/// other entries in wire order, with the member each went to (dgtlrift/cddlc#136).
fn emit_wire_order(w: &mut IndentWriter, cx: &Cx, s: &StructDef, n: &WireOrderNames) {
    let (entry, key, field, method) = (&n.entry, &n.key, &n.field, &n.method);
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    w.blank();
    w.line("/** An other entry: the computed member it went to (its component's name), its key and its value. */");
    w.line(&format!(
        "public record {entry}(String member, Object key, Object value) {{"
    ));
    w.indent();
    w.line("@Override");
    w.line("public boolean equals(Object o) {");
    w.line(&format!(
        "    return o instanceof {entry} that && member.equals(that.member) && Cddl.eq(key, that.key) && Cddl.eq(value, that.value);"
    ));
    w.line("}");
    w.blank();
    w.line("@Override");
    w.line("public int hashCode() {");
    w.line("    return java.util.Objects.hash(member, Cddl.hash(key), Cddl.hash(value));");
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("/** A computed member (its component's name) and the key of an entry it took. */");
    w.line(&format!(
        "public record {key}(String member, Object key) {{}}"
    ));
    w.blank();
    w.line("/**");
    w.line(" * The other entries in the order they were decoded, with the computed member");
    w.line(" * each went to; then those added since, each member's in turn.");
    w.line(" */");
    w.line(&format!("public List<{entry}> {method}() {{"));
    w.indent();
    w.line(&format!("List<{entry}> out = new ArrayList<>();"));
    w.line(&format!(
        "java.util.Set<{key}> seen = new java.util.HashSet<>();"
    ));
    w.line(&format!("if (this.{field} != null) {{"));
    w.indent();
    w.line(&format!("for ({key} o : this.{field}) {{"));
    w.indent();
    w.line("if (o == null || seen.contains(o)) continue;");
    w.line("Map<?, ?> m = switch (o.member()) {");
    w.indent();
    for r in &rests {
        let m = java_member_name(&r.name);
        w.line(&format!("case {} -> this.{m};", java_str(&m)));
    }
    w.line("default -> null;");
    w.dedent();
    w.line("};");
    w.line("if (m != null && m.containsKey(o.key())) {");
    w.line("    seen.add(o);");
    w.line(&format!(
        "    out.add(new {entry}(o.member(), o.key(), m.get(o.key())));"
    ));
    w.line("}");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    for r in &rests {
        let m = java_member_name(&r.name);
        w.line(&format!(
            "for (Map.Entry<{}, {}> e : this.{m}.entrySet()) {{",
            rest_key_type(cx, r),
            java_type(&r.val_ty, true, None)
        ));
        w.line(&format!(
            "    if (!seen.contains(new {key}({}, e.getKey()))) out.add(new {entry}({}, e.getKey(), e.getValue()));",
            java_str(&m),
            java_str(&m)
        ));
        w.line("}");
    }
    w.line("return out;");
    w.dedent();
    w.line("}");
}

/// A map struct's `toRaw` / `fromRaw`: its members by key, in schema order.
fn emit_map_raw(w: &mut IndentWriter, cx: &Cx, s: &StructDef, class: &str) {
    let class = class.to_owned();
    // toRaw
    w.line("/** This value in the format-neutral value model. */");
    w.line("public Object toRaw() {");
    w.indent();
    w.line("validate();");
    w.line("Map<Object, Object> m = new LinkedHashMap<>();");
    for f in struct_fields(s, cx) {
        let member = format!("this.{}", java_member_name(&f.name));
        // An integer key is a Long, which the CBOR writer writes as an
        // integer key; JSON's keys are text (dgtlrift/cddlc#176).
        let key = match &f.key {
            cddlc_ir::FieldKey::Text(t) => java_str(t),
            _ if cx.json() => java_str(&cddlc_codegen::field_key_json(&f.key)),
            other => format!("{}L", cddlc_codegen::field_key_json(other)),
        };
        match &f.occurrence {
            Occurrence::Optional => {
                w.line(&format!(
                    "if ({member} != null) m.put({key}, {});",
                    to_raw(&f.ty, &member)
                ));
            }
            o if is_repeated(o) => {
                w.line("{");
                w.indent();
                w.line("List<Object> l = new ArrayList<>();");
                w.line(&format!(
                    "for ({} x : {member}) l.add({});",
                    java_type(&f.ty, true, None),
                    to_raw(&f.ty, "x")
                ));
                w.line(&format!("m.put({key}, l);"));
                w.dedent();
                w.line("}");
            }
            _ => w.line(&format!("m.put({key}, {});", to_raw(&f.ty, &member))),
        }
    }
    // Each computed member's entries in turn (dgtlrift/cddlc#136).
    for r in s.rest.iter().chain(&s.more_rests) {
        w.line(&format!(
            "for (Map.Entry<{}, {}> e : this.{}.entrySet()) m.put({}, {});",
            rest_key_type(cx, r),
            java_type(&r.val_ty, true, None),
            java_member_name(&r.name),
            if rest_text(cx, r) {
                "e.getKey()".to_owned()
            } else {
                to_raw(&r.key_ty, "e.getKey()")
            },
            to_raw(&r.val_ty, "e.getValue()")
        ));
    }
    let ret = match s.tagged {
        Some(t) => format!("Cddl.tag({}L, m)", t.0),
        None => "m".into(),
    };
    w.line(&format!("return {ret};"));
    w.dedent();
    w.line("}");
    w.blank();

    // fromRaw
    w.line(&format!(
        "/** Reads a {class} from the value model, checking each member's type and constraints. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match s.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(&class)),
        None => "raw".into(),
    };
    let several = !s.more_rests.is_empty();
    let typed = several || s.rest.as_ref().is_some_and(|r| !rest_text(cx, r));
    if typed {
        // Other entries keyed by integers: `1` and `"1"` may both be keys, so
        // the named members are those whose keys match by type (#181).
        let (texts, ints) = named_keys(cx, &s.fields);
        w.line(&format!("Object whole = {raw};"));
        w.line(&format!(
            "Map<String, Object> m = Cddl.namedMembers(whole, {}, List.<String>of({texts}), List.<Long>of({ints}));",
            java_str(&class)
        ));
    } else {
        w.line(&format!(
            "Map<String, Object> m = Cddl.asMap({raw}, {});",
            java_str(&class)
        ));
    }
    let mut args = Vec::new();
    // A map has only the members its schema gives it (RFC 8610 §3.5;
    // dgtlrift/cddlc#102), unless it has other entries.
    if s.rest.is_none() {
        // The first key no member has is an error at it: `[99]` for an
        // integer key, `.x` for text (dgtlrift/cddlc#164).
        let (texts, ints) = if cx.opts.is_json() {
            // JSON keys are text: an integer member's is its decimal text.
            let all: Vec<String> = s
                .fields
                .iter()
                .map(|f| java_str(&cddlc_codegen::field_key_json(&f.key)))
                .collect();
            (all.join(", "), String::new())
        } else {
            named_keys(cx, &s.fields)
        };
        w.line(&format!(
            "Cddl.onlyNamed({raw}, {}, List.<String>of({texts}), List.<Long>of({ints}));",
            java_str(&class)
        ));
    }
    for f in &s.fields {
        let local = format!("f_{}", java_member_name(&f.name));
        // Read keys are text: an integer key as its decimal text.
        let key = java_str(&cddlc_codegen::field_key_json(&f.key));
        let at = format!("{class}.{}", cddlc_codegen::field_key_json(&f.key));
        let step = java_str(&cddlc_codegen::describe::path_step(&f.key, false));
        match &f.occurrence {
            Occurrence::Optional => {
                let is_null = matches!(
                    base_primitive(&f.ty),
                    Some(Primitive::Null | Primitive::Undefined)
                );
                // A present `nil` member is null; for any other type null means absent.
                let cond = if is_null {
                    format!("m.containsKey({key})")
                } else {
                    format!("Cddl.present(m, {key})")
                };
                w.line(&format!(
                    "{} {local} = {cond} ? Cddl.step({step}, () -> {}) : null;",
                    member_type(f),
                    from_raw(&f.ty, &format!("m.get({key})"), &at, None)
                ));
            }
            o if is_repeated(o) => {
                w.line(&format!("{} {local} = new ArrayList<>();", member_type(f)));
                w.line(&format!("if (Cddl.present(m, {key})) {{"));
                w.line(&format!(
                    "    List<Object> l_{local} = Cddl.step({step}, () -> Cddl.asList(m.get({key}), {}));",
                    java_str(&at)
                ));
                w.line(&format!(
                    "    for (int i = 0; i < l_{local}.size(); i++) {{ final int j = i; {local}.add(Cddl.step({step} + \"[\" + j + \"]\", () -> {})); }}",
                    from_raw(&f.ty, &format!("l_{local}.get(j)"), &at, None)
                ));
                w.line("}");
            }
            _ => {
                // Present, or the error is at the map; its value, an error below it.
                w.line(&format!(
                    "Object r_{local} = Cddl.required(m, {key}, {}{});",
                    java_str(&class),
                    if typed { ", whole" } else { "" }
                ));
                w.line(&format!(
                    "{} {local} = Cddl.step({step}, () -> {});",
                    member_type(f),
                    from_raw(&f.ty, &format!("r_{local}"), &at, None)
                ));
            }
        }
        args.push(local);
    }
    if several {
        emit_routed_rests(w, cx, s, &class, &mut args);
    } else if let Some(r) = &s.rest {
        let val = java_type(&r.val_ty, true, None);
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| java_str(&cddlc_codegen::field_key_json(&f.key)))
            .collect();
        if typed {
            let (texts, ints) = named_keys(cx, &s.fields);
            let key_ty = rest_key_type(cx, r);
            w.line(&format!(
                "Map<{key_ty}, {val}> rest = new LinkedHashMap<>();"
            ));
            w.line(&format!(
                "for (Map.Entry<?, ?> e : Cddl.asRawMap(whole, {}).entrySet()) {{",
                java_str(&class)
            ));
            w.indent();
            w.line(&format!(
                "if (Cddl.isNamedKey(e.getKey(), List.<String>of({texts}), List.<Long>of({ints}))) continue;"
            ));
            // At its key; a key of another type is a member the type doesn't
            // have (dgtlrift/cddlc#164, #318).
            w.line(&format!(
                "rest.put(Cddl.step(Cddl.seg(e.getKey()), () -> Cddl.otherKey(() -> {}, e.getValue(), {})), Cddl.step(Cddl.seg(e.getKey()), () -> {}));",
                from_raw(&r.key_ty, "e.getKey()", &format!("{class} key"), None),
                java_str(&format!("no other members ({class})")),
                from_raw(&r.val_ty, "e.getValue()", &format!("{class} value"), None)
            ));
            w.dedent();
            w.line("}");
        } else {
            w.line(&format!("Map<String, {val}> rest = new LinkedHashMap<>();"));
            w.line("for (Map.Entry<String, Object> e : m.entrySet()) {");
            w.indent();
            if !named.is_empty() {
                w.line(&format!(
                    "if (List.of({}).contains(e.getKey())) continue;",
                    named.join(", ")
                ));
            }
            w.line(&format!(
                "rest.put(e.getKey(), Cddl.step(Cddl.seg(e.getKey()), () -> {}));",
                from_raw(&r.val_ty, "e.getValue()", &format!("{class} value"), None)
            ));
            w.dedent();
            w.line("}");
        }
        args.push("rest".into());
    }
    w.line(&format!("{class} out = new {class}({});", args.join(", ")));
    w.line("out.validate();");
    w.line("return out;");
    w.dedent();
    w.line("}");
}

/// Reads the other entries of a map with several members with computed keys
/// (dgtlrift/cddlc#136). In wire order, an entry no named member takes goes to
/// the first of them, in schema order, whose key type it matches and that has
/// room for it; then each must have its fewest entries.
fn emit_routed_rests(
    w: &mut IndentWriter,
    cx: &Cx,
    s: &StructDef,
    class: &str,
    args: &mut Vec<String>,
) {
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    let local = |i: usize| {
        if i == 0 {
            "rest".to_owned()
        } else {
            format!("rest_{}", i + 1)
        }
    };
    for (i, r) in rests.iter().enumerate() {
        w.line(&format!(
            "Map<{}, {}> {} = new LinkedHashMap<>();",
            rest_key_type(cx, r),
            java_type(&r.val_ty, true, None),
            local(i)
        ));
    }
    let wire = wire_order_names(cx, s);
    w.line(&format!("List<{}> order = new ArrayList<>();", wire.key));
    let (texts, ints) = named_keys(cx, &s.fields);
    // The decoded map keeps the entries in wire order.
    w.line(&format!(
        "for (Map.Entry<?, ?> e : Cddl.asRawMap(whole, {}).entrySet()) {{",
        java_str(class)
    ));
    w.indent();
    w.line(&format!(
        "if (Cddl.isNamedKey(e.getKey(), List.<String>of({texts}), List.<Long>of({ints}))) continue;"
    ));
    for (i, r) in rests.iter().enumerate() {
        let l = local(i);
        let key_ty = rest_key_type(cx, r);
        let max = cddlc_ir::member_bounds(&r.occurrence).1;
        // A member with a most entries takes one only while it has room.
        match max {
            Some(max) => w.line(&format!("if ({l}.size() < {max}) {{")),
            None => w.line("{"),
        }
        w.indent();
        w.line(&format!(
            "{key_ty} k = Cddl.tryKey(() -> {});",
            from_raw(&r.key_ty, "e.getKey()", &format!("{class} key"), None)
        ));
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: String = r
            .key_constraints
            .iter()
            .filter_map(|c| java_check(c, &Primitive::Tstr, "k"))
            .map(|c| format!(" && {c}"))
            .collect();
        w.line(&format!("if (k != null{key_ok}) {{"));
        w.line(&format!(
            "    {l}.put(k, Cddl.step(Cddl.seg(e.getKey()), () -> {}));",
            from_raw(&r.val_ty, "e.getValue()", &format!("{class} value"), None)
        ));
        w.line(&format!(
            "    order.add(new {}({}, k));",
            wire.key,
            java_str(&java_member_name(&r.name))
        ));
        w.line("    continue;");
        w.line("}");
        w.dedent();
        w.line("}");
    }
    w.line(&format!(
        "throw Cddl.noOtherMembers(e.getKey(), e.getValue(), {});",
        java_str(&format!("no other members ({class})"))
    ));
    w.dedent();
    w.line("}");
    for (i, r) in rests.iter().enumerate() {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if min > 0 {
            w.line(&format!(
                "if ({}.size() < {min}) throw new Cddl.DecodeError({}, Cddl.diag(whole));",
                local(i),
                java_str(&format!(
                    "at least {min} entries for '{}' ({class})",
                    r.name
                ))
            ));
        }
        args.push(local(i));
    }
    args.push("order".into());
}

/// A record's `toRaw` / `fromRaw` (RFC 8610 §3.4): a list of the members'
/// values, in order. Optional members come last: those present are written up
/// to the first absent one, and one set after an absent one is an error.
fn emit_record_raw(w: &mut IndentWriter, s: &StructDef, class: &str) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_raw_matched(w, s, class);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_raw_repeated(w, s, ri, class);
        return;
    }
    w.line("/** This value in the format-neutral value model: an array of its members. */");
    w.line("public Object toRaw() {");
    w.indent();
    w.line("validate();");
    w.line("List<Object> a = new ArrayList<>();");
    let mut gap = false;
    for f in &s.fields {
        let member = format!("this.{}", java_member_name(&f.name));
        if f.occurrence.is_required() {
            w.line(&format!("a.add({});", to_raw(&f.ty, &member)));
        } else {
            if !gap {
                w.line("boolean gap = false;");
                gap = true;
            }
            w.line(&format!("if ({member} != null) {{"));
            w.indent();
            w.line(&format!(
                "if (gap) throw Cddl.invalid({}, \"set, but an optional member before it isn't\");",
                java_str(&format!("{class}.{}", f.name))
            ));
            w.line(&format!("a.add({});", to_raw(&f.ty, &member)));
            w.dedent();
            w.line("} else {");
            w.line("    gap = true;");
            w.line("}");
        }
    }
    let ret = match s.tagged {
        Some(t) => format!("Cddl.tag({}L, a)", t.0),
        None => "a".into(),
    };
    w.line(&format!("return {ret};"));
    w.dedent();
    w.line("}");
    w.blank();

    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    let want = if required == s.fields.len() {
        required.to_string()
    } else {
        format!("{required} to {}", s.fields.len())
    };
    w.line(&format!(
        "/** Reads a {class} from the value model, checking each member's type and constraints. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match s.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(class)),
        None => "raw".into(),
    };
    w.line(&format!(
        "List<Object> a = Cddl.asList({raw}, {});",
        java_str(class)
    ));
    w.line(&format!(
        "if (a.size() < {required} || a.size() > {}) {{",
        s.fields.len()
    ));
    w.line(&format!(
        "    throw Cddl.invalid({}, \"expected {want} items, got \" + a.size());",
        java_str(class)
    ));
    w.line("}");
    let mut args = Vec::new();
    // One optional member before required ones: present when the array holds
    // every member; those after it move down one when it's absent
    // (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);
    for (i, f) in s.fields.iter().enumerate() {
        let local = format!("f_{}", java_member_name(&f.name));
        let at = format!("{class}.{}", f.name);
        let index = match &before {
            Some(b) if b[i] > 0 => {
                let x = required + b[i];
                format!("a.size() >= {x} ? {i} : {i} - ({x} - a.size())")
            }
            _ => i.to_string(),
        };
        // At its index in the array (dgtlrift/cddlc#164).
        let conv = format!(
            "Cddl.step(\"[\" + ({index}) + \"]\", () -> {})",
            from_raw(&f.ty, &format!("a.get({index})"), &at, None)
        );
        let present = match &before {
            Some(b) => format!("a.size() > {}", required + b[i]),
            None => format!("a.size() > {i}"),
        };
        if f.occurrence.is_required() {
            w.line(&format!("{} {local} = {conv};", member_type(f)));
        } else {
            w.line(&format!(
                "{} {local} = {present} ? {conv} : null;",
                member_type(f)
            ));
        }
        args.push(local);
    }
    w.line(&format!("{class} out = new {class}({});", args.join(", ")));
    w.line("out.validate();");
    w.line("return out;");
    w.dedent();
    w.line("}");
}

/// Throws unless a repeated member's item count, `n`, is within its bounds
/// (dgtlrift/cddlc#134).
fn emit_java_repeat_check(w: &mut IndentWriter, class: &str, f: &FieldDef, n: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(&f.occurrence);
    let at = java_str(&format!("{class}.{}", f.name));
    if min > 0 {
        w.line(&format!("if ({n} < {min}) throw Cddl.invalid({at}, \"needs at least {min} items, got \" + {n});"));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if ({n} > {max}) throw Cddl.invalid({at}, \"has more than {max} items, got \" + {n});"
        ));
    }
}

/// Throws unless `n` items or entries of an array or a map are within
/// `occ`'s bounds (`{ + tstr => tstr }`, dgtlrift/cddlc#505).
fn emit_java_count_check(w: &mut IndentWriter, occ: &Occurrence, class: &str, n: &str, of: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    let at = java_str(class);
    if min > 0 {
        w.line(&format!(
            "if ({n} < {min}) throw Cddl.invalid({at}, \"needs at least {min} {of}, got \" + {n});"
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if ({n} > {max}) throw Cddl.invalid({at}, \"has more than {max} {of}, got \" + {n});"
        ));
    }
}

/// A record with a repeated member (`[primary, * extension, payload]`): the
/// member's items go inline, and the array's length says how many there are
/// (dgtlrift/cddlc#134).
fn emit_record_raw_repeated(w: &mut IndentWriter, s: &StructDef, ri: usize, class: &str) {
    let rf = &s.fields[ri];
    let fixed = s.fields.len() - 1;
    w.line("/** This value in the format-neutral value model: an array of its members. */");
    w.line("public Object toRaw() {");
    w.indent();
    w.line("validate();");
    emit_java_repeat_check(
        w,
        class,
        rf,
        &format!("this.{}.size()", java_member_name(&rf.name)),
    );
    w.line("List<Object> a = new ArrayList<>();");
    for f in &s.fields {
        let member = format!("this.{}", java_member_name(&f.name));
        if f.occurrence.is_required() {
            w.line(&format!("a.add({});", to_raw(&f.ty, &member)));
        } else {
            w.line(&format!(
                "for (var x : {member}) a.add({});",
                to_raw(&f.ty, "x")
            ));
        }
    }
    let ret = match s.tagged {
        Some(t) => format!("Cddl.tag({}L, a)", t.0),
        None => "a".into(),
    };
    w.line(&format!("return {ret};"));
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "/** Reads a {class} from the value model, checking each member's type and constraints. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match s.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(class)),
        None => "raw".into(),
    };
    w.line(&format!(
        "List<Object> a = Cddl.asList({raw}, {});",
        java_str(class)
    ));
    w.line(&format!("if (a.size() < {fixed}) {{"));
    w.line(&format!(
        "    throw Cddl.invalid({}, \"expected at least {fixed} items, got \" + a.size());",
        java_str(class)
    ));
    w.line("}");
    w.line(&format!("int reps = a.size() - {fixed};"));
    emit_java_repeat_check(w, class, rf, "reps");
    let mut args = Vec::new();
    for (i, f) in s.fields.iter().enumerate() {
        let local = format!("f_{}", java_member_name(&f.name));
        let at = format!("{class}.{}", f.name);
        if f.occurrence.is_required() {
            let index = if i < ri {
                i.to_string()
            } else {
                format!("{} + reps", i - 1)
            };
            w.line(&format!(
                "{} {local} = Cddl.step(\"[\" + ({index}) + \"]\", () -> {});",
                member_type(f),
                from_raw(&f.ty, &format!("a.get({index})"), &at, None)
            ));
        } else {
            w.line(&format!("{} {local} = new ArrayList<>();", member_type(f)));
            w.line(&format!(
                "for (int k = 0; k < reps; k++) {{ final int j = {i} + k; {local}.add(Cddl.step(\"[\" + j + \"]\", () -> {})); }}",
                from_raw(&f.ty, "a.get(j)", &at, None)
            ));
        }
        args.push(local);
    }
    w.line(&format!("{class} out = new {class}({});", args.join(", ")));
    w.line("out.validate();");
    w.line("return out;");
    w.dedent();
    w.line("}");
}

/// `if (!(check)) throw` for each of a member's controls on `x`, at the step
/// the Java expression `step` gives.
fn emit_checks_at(
    w: &mut IndentWriter,
    ty: &TypeRef,
    constraints: &[Constraint],
    x: &str,
    step: &str,
) {
    let Some(p) = base_primitive(ty) else { return };
    for c in constraints {
        if let Some(check) = java_check(c, p, x) {
            w.line(&format!(
                "if (!({check})) throw Cddl.violated({step}, {}, {x});",
                java_str(&describe(c))
            ));
        }
    }
}

/// A record matched by type (dgtlrift/cddlc#134): the members' items in
/// order, each repeated member's inline; read with `Cddl.match`, an item
/// fitting a member when it converts to the member's type and meets its
/// controls.
fn emit_record_raw_matched(w: &mut IndentWriter, s: &StructDef, class: &str) {
    w.line("/** This value in the format-neutral value model: an array of its members. */");
    w.line("public Object toRaw() {");
    w.indent();
    w.line("validate();");
    for f in s.fields.iter().filter(|f| is_repeated(&f.occurrence)) {
        emit_java_repeat_check(
            w,
            class,
            f,
            &format!("this.{}.size()", java_member_name(&f.name)),
        );
    }
    w.line("List<Object> a = new ArrayList<>();");
    for f in &s.fields {
        let member = format!("this.{}", java_member_name(&f.name));
        if is_repeated(&f.occurrence) {
            w.line(&format!(
                "for (var x : {member}) a.add({});",
                to_raw(&f.ty, "x")
            ));
        } else if f.occurrence.is_required() {
            w.line(&format!("a.add({});", to_raw(&f.ty, &member)));
        } else {
            w.line(&format!(
                "if ({member} != null) a.add({});",
                to_raw(&f.ty, &member)
            ));
        }
    }
    let ret = match s.tagged {
        Some(t) => format!("Cddl.tag({}L, a)", t.0),
        None => "a".into(),
    };
    w.line(&format!("return {ret};"));
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "/** Reads a {class} from the value model, checking each member's type and constraints. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match s.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(class)),
        None => "raw".into(),
    };
    w.line(&format!(
        "List<Object> a = Cddl.asList({raw}, {});",
        java_str(class)
    ));
    let bounds: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| {
            let max = match max {
                Some(x) if *x <= i32::MAX as u64 => *x as i64,
                _ => -1,
            };
            format!("{{{min}, {max}}}")
        })
        .collect();
    // Whether item i converts to member m's type and meets its controls.
    w.line(&format!(
        "int[] counts = Cddl.match(new int[][] {{{}}}, a.size(), (m, i) -> {{",
        bounds.join(", ")
    ));
    w.indent();
    w.line("try {");
    w.indent();
    w.line("switch (m) {");
    w.indent();
    for (k, f) in s.fields.iter().enumerate() {
        let at = format!("{class}.{}", f.name);
        w.line(&format!("case {k} -> {{"));
        w.indent();
        w.line(&format!(
            "var v = {};",
            from_raw(&f.ty, "a.get(i)", &at, None)
        ));
        emit_checks_at(w, &f.ty, &f.constraints, "v", "\"\"");
        w.dedent();
        w.line("}");
    }
    w.line("default -> {}");
    w.dedent();
    w.line("}");
    w.line("return true;");
    w.dedent();
    w.line("} catch (RuntimeException e) {");
    w.line("    return false;");
    w.line("}");
    w.dedent();
    w.line("});");
    let n = s.fields.len();
    let need: u64 = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|b| b.0)
        .sum();
    w.line(&format!("if (counts[{n}] >= a.size()) {{"));
    w.line(&format!(
        "    throw Cddl.invalid({}, \"expected at least {need} items, got \" + a.size());",
        java_str(class)
    ));
    w.line("}");
    w.line(&format!("if (counts[{n}] >= 0) {{"));
    w.line(&format!(
        "    throw Cddl.unmatched(counts[{n}], {}, a.get(counts[{n}]));",
        java_str(&format!("an item a member of {class} takes"))
    ));
    w.line("}");
    w.line("int pos = 0;");
    let mut args = Vec::new();
    for (k, f) in s.fields.iter().enumerate() {
        let local = format!("f_{}", java_member_name(&f.name));
        let at = format!("{class}.{}", f.name);
        let j = format!("j{k}");
        let read = format!(
            "Cddl.step(\"[\" + {j} + \"]\", () -> {})",
            from_raw(&f.ty, &format!("a.get({j})"), &at, None)
        );
        if is_repeated(&f.occurrence) {
            w.line(&format!("{} {local} = new ArrayList<>();", member_type(f)));
            w.line(&format!("for (int r = 0; r < counts[{k}]; r++) {{"));
            w.indent();
            w.line(&format!("final int {j} = pos;"));
            w.line(&format!("var x = {read};"));
            emit_checks_at(
                w,
                &f.ty,
                &f.constraints,
                "x",
                &format!("\"[\" + {j} + \"]\""),
            );
            w.line(&format!("{local}.add(x);"));
            w.line("pos++;");
            w.dedent();
            w.line("}");
        } else if f.occurrence.is_required() {
            w.line(&format!("final int {j} = pos;"));
            w.line(&format!("{} {local} = {read};", member_type(f)));
            w.line("pos++;");
        } else {
            w.line(&format!("{} {local} = null;", member_type(f)));
            w.line(&format!("if (counts[{k}] == 1) {{"));
            w.indent();
            w.line(&format!("final int {j} = pos;"));
            w.line(&format!("{local} = {read};"));
            w.line("pos++;");
            w.dedent();
            w.line("}");
        }
        args.push(local);
    }
    w.line(&format!("{class} out = new {class}({});", args.join(", ")));
    w.line("out.validate();");
    w.line("return out;");
    w.dedent();
    w.line("}");
}

// ── Enums ─────────────────────────────────────────────────────────────────────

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

/// The raw value a literal variant is written as: its integer, or its CDDL text.
fn literal_wire(v: &EnumVariant) -> String {
    match int_literal(v) {
        Some(n) if n > i64::MAX as i128 => format!("Cddl.uint({})", long_lit(n)),
        Some(n) => long_lit(n),
        // `null` is CBOR / JSON null, not text (dgtlrift/cddlc#147).
        None if is_nil(v) => "null".into(),
        None => java_str(&cddlc_codegen::enum_variant_text(v)),
    }
}

/// Whether a variant is `null` / `nil` (or `undefined`).
fn is_nil(v: &EnumVariant) -> bool {
    matches!(
        &v.ty,
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
    )
}

/// An enum whose variants are all literals: a Java `enum`.
fn emit_literal_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    let class = java_type_name(&e.name);
    emit_javadoc(
        w,
        e.doc.as_deref(),
        &format!("One of the {} literals.", e.name),
    );
    if e.deprecated {
        w.line("@Deprecated");
    }
    jsonb_enum_annotation(w, cx, &class);
    w.line(&format!("public enum {class} {{"));
    w.indent();
    let n = e.variants.len();
    for (i, v) in e.variants.iter().enumerate() {
        let sep = if i + 1 < n { "," } else { ";" };
        w.line(&format!(
            "{}({}, {}){sep}",
            java_enum_constant(&v.name),
            java_str(&to_pascal_case(&v.name)),
            literal_wire(v)
        ));
    }
    w.blank();
    w.line("private final String kind;");
    w.line("private final Object wire;");
    w.blank();
    w.line(&format!("{class}(String kind, Object wire) {{"));
    w.line("    this.kind = kind;");
    w.line("    this.wire = wire;");
    w.line("}");
    w.blank();
    w.line("/** The variant's name in the schema. */");
    w.line("public String kind() {");
    w.line("    return kind;");
    w.line("}");
    w.blank();
    w.line("/** This value in the format-neutral value model. */");
    w.line("public Object toRaw() {");
    let ret = match e.tagged {
        Some(t) => format!("Cddl.tag({}L, wire)", t.0),
        None => "wire".into(),
    };
    w.line(&format!("    return {ret};"));
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {class} from the value model: the variant whose literal it is. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match e.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(&class)),
        None => "raw".into(),
    };
    w.line(&format!("Object v = {raw};"));
    w.line(&format!("for ({class} c : values()) {{"));
    w.line("    if (java.util.Objects.equals(c.wire, v)) return c;");
    w.line("}");
    w.line(&format!("throw Cddl.noVariant({}, v);", java_str(&class)));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &class, false);
    emit_jsonb_enum_adapter(w, cx, &class);
    w.dedent();
    w.line("}");
}

/// An enum with valued variants: a sealed interface with a record per variant.
fn emit_sealed_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    let class = java_type_name(&e.name);
    let qual = Some(cx.pkg);
    emit_javadoc(
        w,
        e.doc.as_deref(),
        &format!("One of the {} variants: a record per variant.", e.name),
    );
    if e.deprecated {
        w.line("@Deprecated");
    }
    jsonb_annotations(w, cx, &class);
    w.line(&format!("public sealed interface {class} {{"));
    w.indent();

    for v in &e.variants {
        let rec = java_variant_record(&e.name, &v.name);
        w.line(&format!("/** The {} variant. */", to_pascal_case(&v.name)));
        jsonb_annotations(w, cx, &class);
        let raw = if let Some(_) = int_literal(v) {
            literal_wire(v)
        } else if has_payload(v) {
            to_raw(&v.ty, "this.value")
        } else {
            literal_wire(v)
        };
        let raw = match e.tagged {
            Some(t) => format!("Cddl.tag({}L, {raw})", t.0),
            None => raw,
        };
        if has_payload(v) {
            let ann = component_annotations(cx, &v.ty, &Occurrence::Required, &[]);
            w.line(&format!(
                "record {rec}({ann}{} value) implements {class} {{",
                java_type(&v.ty, false, qual)
            ));
        } else {
            w.line(&format!("record {rec}() implements {class} {{"));
        }
        w.indent();
        w.line("@Override");
        w.line("public Object toRaw() {");
        if has_payload(v) && is_reference(&v.ty) {
            w.line(&format!(
                "    if (this.value == null) throw Cddl.invalid({}, \"missing\");",
                java_str(&format!("{class}.{rec}"))
            ));
        }
        w.line(&format!("    return {raw};"));
        w.line("}");
        w.blank();
        w.line("@Override");
        w.line("public String kind() {");
        w.line(&format!(
            "    return {};",
            java_str(&to_pascal_case(&v.name))
        ));
        w.line("}");
        if has_payload(v) && is_bytes(&v.ty) {
            emit_content_equality(w, &rec, &["value".to_owned()]);
        }
        w.dedent();
        w.line("}");
        w.blank();
    }

    w.line("/** The variant's name in the schema. */");
    w.line("String kind();");
    w.blank();
    w.line("/** This value in the format-neutral value model. */");
    w.line("Object toRaw();");
    w.blank();

    // fromRaw: literals first, then the variant whose type the value has.
    let at = java_str(&class);
    w.line(&format!(
        "/** Reads a {class} from the value model: literals first, then by the value's type. */"
    ));
    w.line(&format!("static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match e.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {at})", t.0),
        None => "raw".into(),
    };
    w.line(&format!("Object v = {raw};"));
    let payload = |f: &dyn Fn(&Primitive) -> bool| {
        e.variants
            .iter()
            .find(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p)))
    };
    let rec = |v: &EnumVariant| java_variant_record(&e.name, &v.name);
    let text_lits: Vec<&EnumVariant> = e
        .variants
        .iter()
        .filter(|v| !has_payload(v) && int_literal(v).is_none() && !is_nil(v))
        .collect();
    if let Some(v) = e.variants.iter().find(|v| is_nil(v)) {
        w.line(&format!("if (v == null) return new {}();", rec(v)));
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
    // JSON writes bytes as base64url text: read them as text, unless a tstr
    // variant takes any text (the two can't be told apart).
    let json_bytes = any_bytes.filter(|_| cx.json() && tstr.is_none());
    let float_arg = |v: &EnumVariant, x: &str| match &v.ty {
        TypeRef::Primitive(Primitive::Float16 | Primitive::Float32) => format!("(float) {x}"),
        _ => format!("(double) {x}"),
    };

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
                "    return new {}({});",
                rec(v),
                from_raw(&v.ty, "v", &class, qual)
            ));
            w.line("} catch (IllegalArgumentException e) {");
            w.line("    // not this variant");
            w.line("}");
        }
    };
    let prim = |v: &EnumVariant, f: &dyn Fn(&Primitive) -> bool| {
        has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p))
    };
    let json = cx.json();
    let takes_text = |v: &EnumVariant| {
        (!has_payload(v) && int_literal(v).is_none() && !is_nil(v))
            || prim(v, &|p| matches!(p, Primitive::Tstr))
            || (json && prim(v, &|p| matches!(p, Primitive::Bstr)))
    };
    let takes_uint = |v: &EnumVariant| {
        int_literal(v).is_some_and(|n| n >= 0)
            || prim(v, &|p| {
                matches!(p, Primitive::Uint | Primitive::Int) || is_float(p)
            })
    };
    let takes_nint = |v: &EnumVariant| {
        int_literal(v).is_some_and(|n| n < 0)
            || prim(v, &|p| matches!(p, Primitive::Int) || is_float(p))
    };

    if !text_lits.is_empty() || tstr.is_some() || json_bytes.is_some() {
        w.line("if (v instanceof String s) {");
        w.indent();
        probe_before(w, &takes_text);
        for v in &text_lits {
            w.line(&format!(
                "if (s.equals({})) return new {}();",
                java_str(&cddlc_codegen::enum_variant_text(v)),
                rec(v)
            ));
        }
        if let Some(v) = tstr {
            w.line(&format!("return new {}(s);", rec(v)));
        } else if let Some(v) = json_bytes {
            w.line("try {");
            w.line(&format!(
                "    return new {}(Cddl.asBytes(s, {at}));",
                rec(v)
            ));
            w.line("} catch (IllegalArgumentException e) {");
            w.line("    // not base64url: no variant matches");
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
        w.line("if (Cddl.isUint(v)) {");
        w.indent();
        probe_before(w, &takes_uint);
        w.line(&format!("long u = Cddl.asUint(v, {at});"));
        for (v, n) in &pos_lits {
            w.line(&format!(
                "if (u == {}) return new {}();",
                long_lit(*n),
                rec(v)
            ));
        }
        if let Some(v) = uint {
            w.line(&format!("return new {}(u);", rec(v)));
        } else if let Some(v) = int.filter(|v| !negative_only(&v.constraints)) {
            // A `nint` alternative takes no unsigned integer.
            w.line(&format!("if (u >= 0) return new {}(u);", rec(v)));
        } else if let Some(v) = float {
            w.line(&format!("return new {}({});", rec(v), float_arg(v, "u")));
        }
        w.dedent();
        w.line("}");
    }
    if !neg_lits.is_empty() || int.is_some() || float.is_some() {
        w.line("if (v instanceof Long i && i < 0) {");
        w.indent();
        probe_before(w, &takes_nint);
        for (v, n) in &neg_lits {
            w.line(&format!(
                "if (i == {}) return new {}();",
                long_lit(*n),
                rec(v)
            ));
        }
        if let Some(v) = int {
            w.line(&format!("return new {}(i);", rec(v)));
        } else if let Some(v) = float {
            w.line(&format!("return new {}({});", rec(v), float_arg(v, "i")));
        }
        w.dedent();
        w.line("}");
    }
    if let Some(v) = float {
        w.line(&format!(
            "if (v instanceof Double d) return new {}({});",
            rec(v),
            float_arg(v, "d")
        ));
    }
    if let Some(v) = boolean {
        w.line(&format!(
            "if (v instanceof Boolean b) return new {}(b);",
            rec(v)
        ));
    }
    if let Some(v) = bytes {
        w.line(&format!(
            "if (v instanceof byte[] b) return new {}(b);",
            rec(v)
        ));
    }
    for v in e
        .variants
        .iter()
        .filter(|v| has_payload(v) && matches!(&v.ty, TypeRef::Named(_)))
    {
        w.line("try {");
        w.line(&format!(
            "    return new {}({});",
            rec(v),
            from_raw(&v.ty, "v", &class, qual)
        ));
        w.line("} catch (IllegalArgumentException e) {");
        w.line("    // not this variant");
        w.line("}");
    }
    match any_item {
        Some(v) => w.line(&format!("return new {}(v);", rec(v))),
        None => w.line(&format!("throw Cddl.noVariant({at}, v);")),
    }
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &class, true);
    emit_jsonb_codec(w, cx, &class);
    w.dedent();
    w.line("}");
}

// ── Array ─────────────────────────────────────────────────────────────────────

fn emit_array(w: &mut IndentWriter, cx: &Cx, a: &ArrayDef) {
    let class = java_type_name(&a.name);
    let elem = java_type(&a.element, true, None);
    emit_javadoc(w, a.doc.as_deref(), &format!("The {} array.", a.name));
    if a.deprecated {
        w.line("@Deprecated");
    }
    jsonb_annotations(w, cx, &class);
    let ann = if cx.ee() {
        let valid = if matches!(a.element, TypeRef::Named(_)) {
            " @jakarta.validation.Valid"
        } else {
            ""
        };
        format!("@{BV}.NotNull{valid} ")
    } else {
        String::new()
    };
    w.line(&format!(
        "public record {class}({ann}List<{elem}> items) {{"
    ));
    w.indent();
    w.line("/** Checks that the items are present; throws {@link IllegalArgumentException}. */");
    w.line("public void validate() {");
    w.line(&format!(
        "    if (this.items == null) throw Cddl.invalid({}, \"missing items\");",
        java_str(&class)
    ));
    w.line(&format!(
        "    for ({elem} x : this.items) if (x == null) throw Cddl.invalid({}, \"null item\");",
        java_str(&class)
    ));
    w.line("}");
    w.blank();
    w.line("/** This value in the format-neutral value model. */");
    w.line("public Object toRaw() {");
    w.indent();
    w.line("validate();");
    w.line("List<Object> l = new ArrayList<>();");
    // A repeated group: each record's members, inline (dgtlrift/cddlc#90).
    let flat = match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => match cx.module.get(n) {
            Some(TypeDef::Struct(r)) => Some(r.fields.len()),
            _ => None,
        },
        _ => None,
    };
    if flat.is_some() {
        w.line(&format!(
            "for ({elem} x : this.items) l.addAll((List<?>) {});",
            to_raw(&a.element, "x")
        ));
    } else {
        w.line(&format!(
            "for ({elem} x : this.items) l.add({});",
            to_raw(&a.element, "x")
        ));
    }
    let ret = match a.tagged {
        Some(t) => format!("Cddl.tag({}L, l)", t.0),
        None => "l".into(),
    };
    w.line(&format!("return {ret};"));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {class} from the value model, checking each item's type. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match a.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(&class)),
        None => "raw".into(),
    };
    w.line(&format!("List<{elem}> out = new ArrayList<>();"));
    if let Some(n) = flat {
        w.line(&format!(
            "List<Object> all = Cddl.asList({raw}, {});",
            java_str(&class)
        ));
        w.line(&format!(
            "if (all.size() % {n} != 0) throw Cddl.invalid({}, \"a partial group\");",
            java_str(&class)
        ));
        w.line(&format!(
            "for (int i = 0; i < all.size(); i += {n}) {{ final int j = i; out.add(Cddl.inGroup(j, () -> {})); }}",
            from_raw(
                &a.element,
                &format!("all.subList(j, j + {n})"),
                &format!("{class} item"),
                None
            )
        ));
    } else {
        // Each item at its index (dgtlrift/cddlc#164).
        w.line(&format!(
            "List<Object> items = Cddl.asList({raw}, {});",
            java_str(&class)
        ));
        w.line(&format!(
            "for (int i = 0; i < items.size(); i++) {{ final int j = i; out.add(Cddl.step(\"[\" + j + \"]\", () -> {})); }}",
            from_raw(&a.element, "items.get(j)", &format!("{class} item"), None)
        ));
    }
    emit_java_count_check(w, &a.occurrence, &class, "out.size()", "items");
    w.line(&format!("return new {class}(out);"));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &class, false);
    if holds_bytes(&a.element) {
        emit_content_equality(w, &class, &["items".to_owned()]);
    }
    emit_jsonb_codec(w, cx, &class);
    w.dedent();
    w.line("}");
}

// ── Table ─────────────────────────────────────────────────────────────────────

/// A table (`{ * tstr => uint }`): a record holding a `Map` (dgtlrift/cddlc#82).
/// The value model reads a map's keys as text, so its keys are text.
fn emit_table(w: &mut IndentWriter, cx: &Cx, m: &MapDef) {
    let class = java_type_name(&m.name);
    let key = java_type(&m.key_ty, true, None);
    let val = java_type(&m.val_ty, true, None);
    // A JSON object's keys are text: an integer key is written in decimal
    // and integer text read back as an integer (RFC 8727; RFC 9597's
    // `int / text`, whose other text stays text).
    let int_key = cx.opts.is_json() && cddlc_codegen::key_may_be_integer(&m.key_ty, cx.module);
    emit_javadoc(w, m.doc.as_deref(), &format!("The {} table.", m.name));
    if m.deprecated {
        w.line("@Deprecated");
    }
    jsonb_annotations(w, cx, &class);
    let ann = if cx.ee() {
        format!("@{BV}.NotNull ")
    } else {
        String::new()
    };
    w.line(&format!(
        "public record {class}({ann}Map<{key}, {val}> entries) {{"
    ));
    w.indent();
    w.line("/** Checks that the entries are present; throws {@link IllegalArgumentException}. */");
    w.line("public void validate() {");
    w.line(&format!(
        "    if (this.entries == null) throw Cddl.invalid({}, \"missing entries\");",
        java_str(&class)
    ));
    w.line(&format!(
        "    for (Map.Entry<{key}, {val}> e : this.entries.entrySet()) if (e.getKey() == null || e.getValue() == null) throw Cddl.invalid({}, \"null entry\");",
        java_str(&class)
    ));
    w.line("}");
    w.blank();
    w.line("/** This value in the format-neutral value model. */");
    w.line("public Object toRaw() {");
    w.indent();
    w.line("validate();");
    w.line("Map<Object, Object> m = new LinkedHashMap<>();");
    w.line(&format!(
        "for (Map.Entry<{key}, {val}> e : this.entries.entrySet()) m.put({}, {});",
        if int_key {
            format!("String.valueOf({})", to_raw(&m.key_ty, "e.getKey()"))
        } else {
            to_raw(&m.key_ty, "e.getKey()")
        },
        to_raw(&m.val_ty, "e.getValue()")
    ));
    let ret = match m.tagged {
        Some(t) => format!("Cddl.tag({}L, m)", t.0),
        None => "m".into(),
    };
    w.line(&format!("return {ret};"));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {class} from the value model, checking each entry's types. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match m.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(&class)),
        None => "raw".into(),
    };
    w.line(&format!("Map<{key}, {val}> out = new LinkedHashMap<>();"));
    if cx.opts.is_json() {
        w.line(&format!(
            "for (Map.Entry<String, Object> e : Cddl.asMap({raw}, {}).entrySet()) out.put({}, Cddl.step(Cddl.seg(e.getKey()), () -> {}));",
            java_str(&class),
            from_raw(
                &m.key_ty,
                if int_key { "Cddl.intKey(e.getKey())" } else { "e.getKey()" },
                &format!("{class} key"),
                None
            ),
            from_raw(&m.val_ty, "e.getValue()", &format!("{class} value"), None)
        ));
    } else {
        // The keys as read, with their types: an integer key is an integer
        // (dgtlrift/cddlc#181), and an entry's error is at it (#164).
        w.line(&format!(
            "for (Map.Entry<?, ?> e : Cddl.asRawMap({raw}, {}).entrySet()) out.put(Cddl.step(Cddl.seg(e.getKey()), () -> {}), Cddl.step(Cddl.seg(e.getKey()), () -> {}));",
            java_str(&class),
            from_raw(&m.key_ty, "e.getKey()", &format!("{class} key"), None),
            from_raw(&m.val_ty, "e.getValue()", &format!("{class} value"), None)
        ));
    }
    emit_java_count_check(w, &m.occurrence, &class, "out.size()", "entries");
    w.line(&format!("return new {class}(out);"));
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &class, false);
    emit_jsonb_codec(w, cx, &class);
    w.dedent();
    w.line("}");
}

// ── Alias ─────────────────────────────────────────────────────────────────────

fn emit_alias(w: &mut IndentWriter, cx: &Cx, a: &AliasDef) {
    let class = java_type_name(&a.name);
    let inner = java_type(&a.ty, false, None);
    emit_javadoc(w, a.doc.as_deref(), &format!("A {} value.", a.name));
    if a.deprecated {
        w.line("@Deprecated");
    }
    jsonb_annotations(w, cx, &class);
    let ann = component_annotations(cx, &a.ty, &Occurrence::Required, &a.constraints);
    w.line(&format!("public record {class}({ann}{inner} value) {{"));
    w.indent();
    w.line(
        "/** Checks the CDDL constraints on the value; throws {@link IllegalArgumentException}. */",
    );
    w.line("public void validate() {");
    w.indent();
    if is_reference(&a.ty) {
        w.line(&format!(
            "if (this.value == null) throw Cddl.invalid({}, \"missing\");",
            java_str(&class)
        ));
    }
    emit_checks(w, &a.ty, &a.constraints, "this.value", "");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("/** This value in the format-neutral value model. */");
    w.line("public Object toRaw() {");
    w.line("    validate();");
    let raw = to_raw(&a.ty, "this.value");
    let ret = match a.tagged {
        Some(t) => format!("Cddl.tag({}L, {raw})", t.0),
        None => raw,
    };
    w.line(&format!("    return {ret};"));
    w.line("}");
    w.blank();
    w.line(&format!(
        "/** Reads a {class} from the value model, checking its type and constraints. */"
    ));
    w.line(&format!("public static {class} fromRaw(Object raw) {{"));
    w.indent();
    let raw = match a.tagged {
        Some(t) => format!("Cddl.untag(raw, {}L, {})", t.0, java_str(&class)),
        None => "raw".into(),
    };
    w.line(&format!(
        "{class} out = new {class}({});",
        from_raw(&a.ty, &raw, &class, None)
    ));
    w.line("out.validate();");
    w.line("return out;");
    w.dedent();
    w.line("}");
    emit_encode_decode(w, cx, &class, false);
    if is_bytes(&a.ty) {
        emit_content_equality(w, &class, &["value".to_owned()]);
    }
    emit_jsonb_codec(w, cx, &class);
    w.dedent();
    w.line("}");
}

// ── Tests ─────────────────────────────────────────────────────────────────────

fn emit_tests(cx: &Cx) -> String {
    let mut w = IndentWriter::new(4);
    header(&mut w, cx);
    w.line("import static org.junit.jupiter.api.Assertions.assertArrayEquals;");
    w.line("import static org.junit.jupiter.api.Assertions.assertEquals;");
    w.line("import static org.junit.jupiter.api.Assertions.assertFalse;");
    w.line("import static org.junit.jupiter.api.Assertions.assertThrows;");
    w.line("import static org.junit.jupiter.api.Assertions.assertTrue;");
    w.blank();
    w.line("import java.nio.charset.StandardCharsets;");
    w.line("import java.util.List;");
    w.line("import java.util.Map;");
    w.line("import org.junit.jupiter.api.Test;");
    w.blank();
    w.line("/** Roundtrip tests: each value encodes, decodes and compares equal. */");
    w.line("class RoundtripTest {");
    w.indent();
    if cx.ee() {
        w.line("private static final jakarta.validation.Validator VALIDATOR =");
        w.line("    jakarta.validation.Validation.buildDefaultValidatorFactory().getValidator();");
        if cx.jsonb() {
            w.line("private static final jakarta.json.bind.Jsonb JSONB = jakarta.json.bind.JsonbBuilder.create();");
        }
        w.blank();
    }
    w.line("/** Encodes the value, decodes it back and checks it is equal; Jakarta EE also checks it with Bean Validation and JSON-B. */");
    w.line("private static <T> void roundtrip(T original, byte[] encoded, java.util.function.Function<byte[], T> decode, Class<T> type) {");
    w.indent();
    w.line("assertEquals(original, decode.apply(encoded));");
    if cx.ee() {
        w.line("var violations = VALIDATOR.validate(original);");
        w.line("assertTrue(violations.isEmpty(), () -> \"constraint violations: \" + violations);");
    }
    if cx.jsonb() {
        w.line("String json = JSONB.toJson(original);");
        w.line("assertEquals(new String(encoded, StandardCharsets.UTF_8), json);");
        w.line("assertEquals(original, JSONB.fromJson(json, type));");
    }
    w.dedent();
    w.line("}");
    w.blank();

    let mut used = std::collections::HashSet::new();
    let mut test = |w: &mut IndentWriter, name: String, body: Vec<String>| {
        let mut n = name.clone();
        let mut i = 2;
        while !used.insert(n.clone()) {
            n = format!("{name}{i}");
            i += 1;
        }
        w.line("@Test");
        w.line(&format!("void {n}() {{"));
        w.indent();
        for l in body {
            w.line(&l);
        }
        w.dedent();
        w.line("}");
        w.blank();
    };

    for (_, def) in &cx.module.types {
        match def {
            TypeDef::Struct(s) => {
                let class = java_type_name(&s.name);
                for (suffix, explicit) in [("Default", false), ("Explicit", true)] {
                    let value = java_struct_value(cx, s, explicit, 0);
                    let mut body = vec![
                        format!("{class} original = {value};"),
                        format!("roundtrip(original, original.encode(), {class}::decode, {class}.class);"),
                    ];
                    // Decoding keeps the order the other entries came in
                    // (dgtlrift/cddlc#136).
                    if !s.more_rests.is_empty() {
                        let n = wire_order_names(cx, s);
                        body.push(format!(
                            "{class} decoded = {class}.decode(original.encode());"
                        ));
                        body.push(format!(
                            "assertEquals(original.{m}(), decoded.{m}());",
                            m = n.method
                        ));
                        body.push(format!(
                            "assertEquals(decoded.{m}().size(), decoded.{f}().size());",
                            m = n.method,
                            f = n.field
                        ));
                    }
                    test(&mut w, format!("{}Roundtrip{suffix}", camel(&s.name)), body);
                }
                if s.tagged.is_some() && !cx.json() {
                    let value = java_struct_value(cx, s, false, 0);
                    test(
                        &mut w,
                        format!("{}EncodeHasTag", camel(&s.name)),
                        vec![
                            format!("byte[] data = {value}.encode();"),
                            "assertEquals(6, (data[0] & 0xff) >> 5, \"CBOR major type 6 (tag)\");"
                                .into(),
                        ],
                    );
                }
            }
            TypeDef::Enum(e) => {
                let class = java_type_name(&e.name);
                let takes_text = e.variants.iter().any(|v| {
                    has_payload(v) && matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr))
                });
                for v in &e.variants {
                    // In JSON a byte string is text, which a tstr variant reads first.
                    if cx.json() && takes_text && has_payload(v) && is_bytes(&v.ty) {
                        continue;
                    }
                    let value = java_variant_value(cx, e, v, 0);
                    // A map variant with the same members as an earlier one
                    // decodes as that one, to the same encoding
                    // (dgtlrift/cddlc#192).
                    let ambiguous = cddlc_codegen::decodes_as_earlier(e, v, cx.module);
                    let check = if ambiguous && cddlc_codegen::is_map_valued(&v.ty, cx.module) {
                        // A map the earlier alternative writes in its own
                        // member order: the decoded value keeps its encoding
                        // (dgtlrift/cddlc#443).
                        format!("{class} once = {class}.decode(original.encode()); assertArrayEquals(once.encode(), {class}.decode(once.encode()).encode());")
                    } else if ambiguous {
                        format!("assertArrayEquals(original.encode(), {class}.decode(original.encode()).encode());")
                    } else {
                        format!("roundtrip(original, original.encode(), {class}::decode, {class}.class);")
                    };
                    test(
                        &mut w,
                        format!("{}Roundtrip{}", camel(&e.name), to_pascal_case(&v.name)),
                        vec![
                            format!("{class} original = {value};"),
                            check,
                            format!(
                                "assertEquals({}, original.kind());",
                                java_str(&to_pascal_case(&v.name))
                            ),
                        ],
                    );
                }
                let lits: Vec<i128> = e.variants.iter().filter_map(int_literal).collect();
                let takes_number = e.variants.iter().any(|v| has_payload(v) && matches!(&v.ty,
                    TypeRef::Primitive(p) if matches!(p, Primitive::Uint | Primitive::Int) || is_float(p)));
                if !lits.is_empty() && !takes_number && e.tagged.is_none() {
                    if let Some(other) = (0i128..24).find(|k| !lits.contains(k)) {
                        // A CBOR unsigned integer below 24 is the one byte itself.
                        let data = if cx.json() {
                            format!("\"{other}\".getBytes(StandardCharsets.UTF_8)")
                        } else {
                            format!("new byte[] {{{other}}}")
                        };
                        test(&mut w, format!("{}RejectsUnnamedInteger", camel(&e.name)), vec![
                            format!("assertThrows(IllegalArgumentException.class, () -> {class}.decode({data}));"),
                        ]);
                    }
                }
            }
            TypeDef::Alias(a) => {
                let class = java_type_name(&a.name);
                let valid = java_value(cx, &a.ty, &Occurrence::Required, &a.constraints, false, 1);
                test(&mut w, format!("{}RoundtripValid", camel(&a.name)), vec![
                    format!("{class} original = new {class}({valid});"),
                    format!("roundtrip(original, original.encode(), {class}::decode, {class}.class);"),
                ]);
                if let Some((bad, c)) = java_invalid_value(&a.constraints, &a.ty) {
                    let mut body = vec![format!("assertThrows(IllegalArgumentException.class, () -> new {class}({bad}).encode());")];
                    let annotated = base_primitive(&a.ty)
                        .is_some_and(|p| !constraint_annotations(c, p).is_empty());
                    if cx.ee() && annotated {
                        body.push(format!("assertFalse(VALIDATOR.validate(new {class}({bad})).isEmpty(), \"Bean Validation should reject it\");"));
                    }
                    test(&mut w, format!("{}InvalidRejected", camel(&a.name)), body);
                }
            }
            TypeDef::Array(a) => {
                let class = java_type_name(&a.name);
                let item = java_value(cx, &a.element, &Occurrence::Required, &[], true, 1);
                // Not when it needs items (`[+ int]`; dgtlrift/cddlc#505).
                if cddlc_codegen::may_be_empty(&a.occurrence) {
                    test(&mut w, format!("{}RoundtripEmpty", camel(&a.name)), vec![
                        format!("{class} original = new {class}(List.of());"),
                        format!("roundtrip(original, original.encode(), {class}::decode, {class}.class);"),
                    ]);
                }
                let items =
                    vec![item; cddlc_codegen::fill_count(&a.occurrence, 2) as usize].join(", ");
                test(&mut w, format!("{}RoundtripItems", camel(&a.name)), vec![
                    format!("{class} original = new {class}(List.of({items}));"),
                    format!("roundtrip(original, original.encode(), {class}::decode, {class}.class);"),
                ]);
            }
            TypeDef::Map(m) => {
                let class = java_type_name(&m.name);
                // Not when it needs entries (`{ + tstr => tstr }`; dgtlrift/cddlc#505).
                if cddlc_codegen::may_be_empty(&m.occurrence) {
                    test(&mut w, format!("{}RoundtripEmpty", camel(&m.name)), vec![
                        format!("{class} original = new {class}(Map.of());"),
                        format!("roundtrip(original, original.encode(), {class}::decode, {class}.class);"),
                    ]);
                }
                test(&mut w, format!("{}RoundtripEntries", camel(&m.name)), vec![
                    format!("{class} original = {};", java_table_value(cx, m, true, 1)),
                    format!("roundtrip(original, original.encode(), {class}::decode, {class}.class);"),
                ]);
            }
        }
    }
    w.dedent();
    w.line("}");
    let s = w.finish();
    format!("{}\n", s.trim_end())
}

// ── Test values ───────────────────────────────────────────────────────────────

/// Nesting depth past which a named type's test value is not built further.
const MAX_FIXTURE_DEPTH: usize = 4;

fn java_struct_value(cx: &Cx, s: &StructDef, explicit: bool, depth: usize) -> String {
    let mut args: Vec<String> = s
        .fields
        .iter()
        .map(|f| {
            java_value(
                cx,
                &f.ty,
                &f.occurrence,
                &f.constraints,
                explicit,
                depth + 1,
            )
        })
        .collect();
    // The other entries: one when explicit or when the map needs one. A later
    // computed member gets entries only when it needs them, with keys no
    // member before it takes (dgtlrift/cddlc#136).
    for (n, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if !((n == 0 && explicit) || min > 0) {
            args.push("Map.of()".into());
            continue;
        }
        // An entry's value can't be null (an `any`'s default).
        let mut v = java_value(
            cx,
            &r.val_ty,
            &Occurrence::Required,
            &[],
            explicit,
            depth + 1,
        );
        if v == "null" {
            v = java_value(cx, &r.val_ty, &Occurrence::Required, &[], true, depth + 1);
        }
        let entries: Vec<String> = (0..min.max(1))
            .map(|i| {
                let key = if matches!(r.key_ty, TypeRef::Primitive(Primitive::Tstr)) {
                    java_str(&cddlc_codegen::rest_text_key(s, n, i as usize))
                } else {
                    java_rest_test_key(cx, r, n as u64 * 100 + i, explicit, depth)
                };
                format!("{key}, {v}")
            })
            .collect();
        args.push(format!("Map.of({})", entries.join(", ")));
    }
    format!("new {}({})", java_type_name(&s.name), args.join(", "))
}

/// A test key for a map's other entries: text, or 1000 + n for an integer key
/// (-1000 - n when only negative ones fit); the first one is its type's own
/// test value (dgtlrift/cddlc#181).
fn java_rest_test_key(
    cx: &Cx,
    r: &cddlc_ir::MapRest,
    n: u64,
    explicit: bool,
    depth: usize,
) -> String {
    if rest_text(cx, r) {
        return if n == 0 {
            "\"other-key\"".to_owned()
        } else {
            format!("\"other-key-{n}\"")
        };
    }
    match &r.key_ty {
        TypeRef::Primitive(Primitive::Uint | Primitive::Int) if n > 0 => format!("{}L", 1000 + n),
        // A choice (`Object`) of text and integers takes text no member has
        // (RFC 9581's `* (int/tstr) => any`, whose `-1` is a member's key,
        // dgtlrift/cddlc#435).
        TypeRef::Choice(cs)
            if cs
                .iter()
                .any(|c| matches!(c, TypeRef::Primitive(Primitive::Tstr))) =>
        {
            if n == 0 {
                "\"other-key\"".to_owned()
            } else {
                format!("\"other-key-{n}\"")
            }
        }
        TypeRef::Named(name) if n > 0 => match cx.module.get(name) {
            Some(TypeDef::Alias(a))
                if matches!(a.ty, TypeRef::Primitive(Primitive::Int | Primitive::Uint)) =>
            {
                let k = if negative_only(&a.constraints) {
                    -1000 - n as i64
                } else {
                    1000 + n as i64
                };
                format!("new {}({k}L)", java_type_name(name))
            }
            _ => java_value(
                cx,
                &r.key_ty,
                &Occurrence::Required,
                &[],
                explicit,
                depth + 1,
            ),
        },
        _ => java_value(
            cx,
            &r.key_ty,
            &Occurrence::Required,
            &[],
            explicit,
            depth + 1,
        ),
    }
}

fn java_variant_value(cx: &Cx, e: &EnumDef, v: &EnumVariant, depth: usize) -> String {
    let class = java_type_name(&e.name);
    if e.variants.iter().all(|v| !has_payload(v)) {
        return format!("{class}.{}", java_enum_constant(&v.name));
    }
    let rec = java_variant_record(&e.name, &v.name);
    if !has_payload(v) {
        return format!("new {class}.{rec}()");
    }
    format!(
        "new {class}.{rec}({})",
        java_value(cx, &v.ty, &Occurrence::Required, &[], true, depth + 1)
    )
}

/// A valid test value: the literal a type is pinned to, a value inside its
/// constraints, or a default/explicit value.
fn java_value(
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
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            let item = java_value(cx, ty, &Occurrence::Required, constraints, explicit, depth);
            let items: Vec<String> = (0..cddlc_codegen::repeat_bounds(occ).0)
                .map(|_| item.clone())
                .collect();
            return format!("List.of({})", items.join(", "));
        }
        _ => {}
    }
    if let Some(p) = base_primitive(ty) {
        if let Some(l) = constraints.iter().find_map(|c| match c {
            Constraint::Eq(v) if literal_fits(v, p) => java_literal(v, p),
            _ => None,
        }) {
            return l;
        }
        // `.regexp` (and `.abnf`, as one): text the pattern accepts.
        if matches!(p, Primitive::Tstr)
            && constraints
                .iter()
                .any(|c| matches!(c, Constraint::Regexp { .. }))
        {
            if let Some(cddlc_codegen::SampleValue::Text(t)) =
                cddlc_codegen::constrained_sample(p, constraints)
            {
                return java_str(&t);
            }
        }
        for c in constraints {
            match (c, p) {
                // `.bits`: every allowed bit set (dgtlrift/cddlc#107).
                (Constraint::Bits(b), Primitive::Uint) => {
                    return long_lit(cddlc_codegen::bits_mask_u64(b) as i128)
                }
                (Constraint::Bits(b), Primitive::Bstr) => {
                    let bytes = cddlc_codegen::bits_mask_bytes(b)
                        .iter()
                        .map(|x| format!("(byte) {x:#04x}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return format!("new byte[] {{ {bytes} }}");
                }
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Tstr,
                ) => return java_str(&"a".repeat(*n)),
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Bstr,
                ) => return format!("new byte[{n}]"),
                (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Int) => {
                    return long_lit(*lo as i128)
                }
                // A `uint` with an int range (RFC 9171's `block-number:
                // (uint .gt 1)`, dgtlrift/cddlc#440).
                (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Uint) => {
                    return long_lit((*lo).max(0) as i128)
                }
                (Constraint::ValueRangeUint { min: Some(lo), .. }, Primitive::Uint) => {
                    return long_lit(*lo as i128)
                }
                // Only an upper bound: the largest value under it.
                (
                    Constraint::ValueRangeInt {
                        min: None,
                        max: Some(hi),
                        inclusive,
                    },
                    Primitive::Int,
                ) => {
                    return long_lit(if *inclusive {
                        *hi as i128
                    } else {
                        *hi as i128 - 1
                    });
                }
                // A float inside its bounds (dgtlrift/cddlc#360).
                (Constraint::ValueRangeF64 { .. }, _) if is_float(p) => {
                    let v =
                        cddlc_ir::float_range_sample(constraints, if explicit { 1.5 } else { 0.0 });
                    if let Some(v) = v {
                        let suffix = if matches!(p, Primitive::Float16 | Primitive::Float32) {
                            "f"
                        } else {
                            ""
                        };
                        return format!("{v:?}{suffix}");
                    }
                }
                _ => {}
            }
        }
    }
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => (if explicit { "42L" } else { "0L" }).into(),
            Primitive::Int => (if explicit { "-1L" } else { "0L" }).into(),
            Primitive::Bool => explicit.to_string(),
            // 1.5 is exact as a float32, so it reads back unchanged from any decoder.
            Primitive::Float16 | Primitive::Float32 => {
                (if explicit { "1.5f" } else { "0.0f" }).into()
            }
            Primitive::Float64 | Primitive::Float => (if explicit { "1.5" } else { "0.0" }).into(),
            Primitive::Tstr => (if explicit { "\"hello\"" } else { "\"\"" }).into(),
            Primitive::Bstr => (if explicit {
                "new byte[] {1, 2}"
            } else {
                "new byte[0]"
            })
            .into(),
            // An item that isn't a byte string, `[1, "a"]` (dgtlrift/cddlc#178), or `null`.
            Primitive::Any => (if explicit {
                "java.util.List.of(1L, \"a\")"
            } else {
                "null"
            })
            .into(),
            Primitive::Null | Primitive::Undefined => "Cddl.Null.NULL".into(),
        },
        TypeRef::Tagged(_, inner) => java_value(
            cx,
            inner,
            &Occurrence::Required,
            constraints,
            explicit,
            depth,
        ),
        // A choice's first alternative (null isn't a value of it).
        TypeRef::Choice(cs) => match cs.first() {
            Some(first) => java_value(cx, first, &Occurrence::Required, &[], explicit, depth),
            None => "null".into(),
        },
        TypeRef::Named(n) => {
            let class = java_type_name(n);
            // Past the limit, a few levels more of the least value: its
            // required members, and the items it needs, which stop unless
            // the schema has no finite value (dgtlrift/cddlc#505). An alias
            // keeps its explicit value: an `any`'s least is `null`.
            let explicit = explicit
                && (depth <= MAX_FIXTURE_DEPTH
                    || matches!(cx.module.get(n), Some(TypeDef::Alias(_))));
            match cx.module.get(n) {
                // Where the nesting stops, an array or table is empty, not
                // null: a required one must be there (dgtlrift/cddlc#245);
                // one that needs items has them, up to the cap.
                Some(TypeDef::Array(a))
                    if depth > MAX_FIXTURE_DEPTH
                        && (cddlc_codegen::may_be_empty(&a.occurrence)
                            || depth > MAX_FIXTURE_DEPTH + 8) =>
                {
                    format!("new {class}(List.of())")
                }
                Some(TypeDef::Map(m))
                    if depth > MAX_FIXTURE_DEPTH
                        && (cddlc_codegen::may_be_empty(&m.occurrence)
                            || depth > MAX_FIXTURE_DEPTH + 8) =>
                {
                    format!("new {class}(Map.of())")
                }
                // An enum takes a variant that doesn't nest, if it has one
                // (`link = next / null`; dgtlrift/cddlc#224), not `null` if it
                // can: an optional member's `null` reads back as absent.
                Some(TypeDef::Enum(e)) if depth >= MAX_FIXTURE_DEPTH => e
                    .variants
                    .iter()
                    .find(|v| {
                        !matches!(v.ty, TypeRef::Named(_) | TypeRef::Primitive(Primitive::Null))
                    })
                    .or_else(|| {
                        e.variants.iter().find(|v| {
                            matches!(&v.ty, TypeRef::Named(m) if !cddlc_codegen::reaches_itself(m, cx.module))
                        })
                    })
                    .or_else(|| e.variants.iter().find(|v| !matches!(v.ty, TypeRef::Named(_))))
                    .map(|v| java_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| "null".into()),
                // An alias doesn't nest by itself, and a struct goes a few
                // levels further, so a required one is there: its members
                // stop the nesting (RFC 8727's `IDREFType`, `PostalAddress`).
                // One that doesn't hold itself is built in full (dgtlrift/cddlc#445).
                Some(TypeDef::Struct(_))
                    if depth > MAX_FIXTURE_DEPTH + 8 && cddlc_codegen::reaches_itself(n, cx.module) =>
                {
                    "null".into()
                }
                Some(TypeDef::Struct(s)) => java_struct_value(cx, s, explicit, depth),
                Some(TypeDef::Alias(a)) => format!(
                    "new {class}({})",
                    java_value(
                        cx,
                        &a.ty,
                        &Occurrence::Required,
                        &a.constraints,
                        explicit,
                        depth + 1
                    )
                ),
                Some(TypeDef::Enum(e)) => e
                    .variants
                    .first()
                    .map(|v| java_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| "null".into()),
                // The items it needs (`[+ int]`; dgtlrift/cddlc#505).
                Some(TypeDef::Array(a)) if !cddlc_codegen::may_be_empty(&a.occurrence) => {
                    let mut item = java_value(cx, &a.element, &Occurrence::Required, &[], explicit, depth + 1);
                    let count = cddlc_codegen::fill_count(&a.occurrence, 0) as usize;
                    // No item where the nesting stops: left out, as an
                    // optional member is.
                    if item == "null" && matches!(a.element, TypeRef::Named(_)) {
                        return "null".into();
                    }
                    // An `any`'s default is null, which `List.of` refuses.
                    if item == "null" {
                        item = java_value(cx, &a.element, &Occurrence::Required, &[], true, depth + 1);
                    }
                    format!("new {class}(List.of({}))", vec![item; count].join(", "))
                }
                Some(TypeDef::Array(_)) => format!("new {class}(List.of())"),
                Some(TypeDef::Map(m)) => java_table_value(cx, m, explicit, depth),
                None => "null".into(),
            }
        }
    }
}

/// A table with one entry.
fn java_table_value(cx: &Cx, m: &MapDef, explicit: bool, depth: usize) -> String {
    // Empty where its entry would stop the nesting (dgtlrift/cddlc#245), if
    // it may be (dgtlrift/cddlc#505).
    if depth >= MAX_FIXTURE_DEPTH && cddlc_codegen::may_be_empty(&m.occurrence)
        || depth > MAX_FIXTURE_DEPTH + 8
    {
        return format!("new {}(Map.of())", java_type_name(&m.name));
    }
    let key = java_value(
        cx,
        &m.key_ty,
        &Occurrence::Required,
        &[],
        explicit,
        depth + 1,
    );
    let mut val = java_value(
        cx,
        &m.val_ty,
        &Occurrence::Required,
        &[],
        explicit,
        depth + 1,
    );
    // An entry's value can't be null (an `any`'s default), as `Map.of`
    // refuses it (webdriver-bidi's `EmptyParams = { Extensible }`,
    // dgtlrift/cddlc#443).
    if val == "null" {
        val = java_value(cx, &m.val_ty, &Occurrence::Required, &[], true, depth + 1);
    }
    format!("new {}(Map.of({key}, {val}))", java_type_name(&m.name))
}

/// A value just outside an alias's constraints, and the constraint it breaks.
fn java_invalid_value<'a>(
    constraints: &'a [Constraint],
    ty: &TypeRef,
) -> Option<(String, &'a Constraint)> {
    let p = base_primitive(ty)?;
    for c in constraints {
        let bad = match (c, p) {
            (Constraint::SizeExact(n), Primitive::Tstr) => java_str(&"a".repeat(n + 1)),
            (Constraint::SizeExact(n), Primitive::Bstr | Primitive::Any) => {
                format!("new byte[{}]", n + 1)
            }
            (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Int) if *lo > i64::MIN => {
                long_lit(*lo as i128 - 1)
            }
            (Constraint::ValueRangeUint { min: Some(lo), .. }, Primitive::Uint) if *lo > 0 => {
                long_lit(*lo as i128 - 1)
            }
            (Constraint::ValueRangeUint { max: Some(hi), .. }, Primitive::Uint)
                if *hi < i64::MAX as u64 =>
            {
                long_lit(*hi as i128 + 1)
            }
            _ => continue,
        };
        return Some((bad, c));
    }
    None
}

/// Text as a Java string literal: control characters escaped as Java
/// writes them, not as Rust's `\u{7}` (dgtlrift/cddlc#137).
fn q_lit<S: AsRef<str> + ?Sized>(s: &S) -> String {
    cddlc_codegen::string_literal(s.as_ref(), cddlc_codegen::StringSyntax::Java)
}
