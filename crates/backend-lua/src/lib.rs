/// Lua backend for cddlc: Lua 5.3, 5.4 and 5.5, with no runtime dependencies.
///
/// Emits a LuaRocks package:
///   <module>-cbor/
///     <module>-cbor-0.1.0-1.rockspec
///     src/<module>.lua           ← types + an embedded CBOR (or JSON) codec
///     spec/<module>_spec.lua     ← busted roundtrip specs
///
/// Every type is a table on the module with `validate`, `to_raw` / `from_raw`
/// (to and from a typed item model, which keeps text and bytes, and integers
/// and floats, apart) and `encode` / `decode`. Structs and arrays are tables
/// with that metatable (`v:encode()`); enums are `{ kind = ..., value = ... }`
/// tables made by constructors (`M.Level.Uint(5)`); aliases are plain values
/// (`M.DeviceId.encode("...")`).
mod runtime;

use cddlc_codegen::{
    to_pascal_case, to_snake_case, Backend, CodegenError, CodegenOptions, CodegenOutput,
    GeneratedFile, IndentWriter,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, FieldDef, IrModule, LiteralValue, MapDef,
    Occurrence, Primitive, StructDef, TypeDef, TypeRef,
};

pub struct LuaBackend;

impl Backend for LuaBackend {
    fn language_name(&self) -> &str {
        "Lua"
    }
    fn file_extension(&self) -> &str {
        "lua"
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
        cddlc_codegen::check_rest_keys(module, opts, "Lua", true)?;
        cddlc_codegen::check_several_rests(module, "Lua", opts)?;
        let name = module.name.as_str();
        let dir = format!("{name}-{}", if opts.is_json() { "json" } else { "cbor" });
        let modname = lua_module_name(name, opts.namespace.as_deref());
        let file = modname.replace('.', "/");
        let spec = modname.replace('.', "_");
        let cx = Cx {
            module,
            opts,
            modname: &modname,
        };
        Ok(CodegenOutput {
            files: vec![
                GeneratedFile {
                    path: format!("{dir}/{}-0.1.0-1.rockspec", dir.to_lowercase()),
                    content: emit_rockspec(&cx, &dir, &file),
                },
                GeneratedFile {
                    path: format!("{dir}/src/{file}.lua"),
                    content: emit_module(&cx),
                },
                GeneratedFile {
                    path: format!("{dir}/spec/{spec}_spec.lua"),
                    content: emit_spec(&cx),
                },
            ],
        })
    }
}

struct Cx<'a> {
    module: &'a IrModule,
    opts: &'a CodegenOptions,
    modname: &'a str,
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
}

// ── Names ─────────────────────────────────────────────────────────────────────

const LUA_KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "global", "goto",
    "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// Member names that would hide a type's functions on an instance.
#[rustfmt::skip]
const RESERVED_MEMBERS: &[&str] = &[
    "decode",
    "encode",
    "from_raw",
    "new",
    "to_raw",
    "validate",
];

/// The Lua module name: `--namespace` when given, else the module name, each
/// dotted part a lowercase identifier (`simple-values` → `simple_values`).
pub fn lua_module_name(module: &str, namespace: Option<&str>) -> String {
    namespace
        .unwrap_or(module)
        .split('.')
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
            if LUA_KEYWORDS.contains(&s.as_str()) {
                s.push('_');
            }
            s
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// The type table of a CDDL rule on the module (`M.SensorReading`).
pub fn lua_type_name(name: &str) -> String {
    let n = to_pascal_case(name);
    if n.is_empty() {
        "Type".into()
    } else {
        n
    }
}

/// The Lua name of a struct member: snake_case, renamed when it is a keyword or
/// would hide one of the type's functions.
pub fn lua_member_name(name: &str) -> String {
    let mut s = to_snake_case(name);
    if s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    if LUA_KEYWORDS.contains(&s.as_str()) || RESERVED_MEMBERS.contains(&s.as_str()) {
        s.push('_');
    }
    s
}

/// A Lua string literal; bytes outside printable ASCII are `\ddd` escapes.
pub fn lua_str(s: &str) -> String {
    lua_bytes(s.as_bytes())
}

/// A Lua string literal holding these bytes.
pub fn lua_bytes(b: &[u8]) -> String {
    let mut out = String::from("\"");
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(c as char),
            _ => {
                // \ddd takes up to three digits: pad so a following digit isn't read in.
                let next_digit = b.get(i + 1).is_some_and(|n| n.is_ascii_digit());
                if next_digit {
                    out.push_str(&format!("\\{c:03}"))
                } else {
                    out.push_str(&format!("\\{c}"))
                }
            }
        }
    }
    out.push('"');
    out
}

/// A Lua integer literal; one past i64::MAX is written in hex, which Lua reads
/// as its 64-bit pattern.
fn lua_int(n: i128) -> String {
    if n > i64::MAX as i128 {
        format!("0x{:x}", n as u64)
    } else if n == i64::MIN as i128 {
        "math.mininteger".into()
    } else {
        n.to_string()
    }
}

fn lua_float(f: f64) -> String {
    let s = format!("{f:?}");
    if s.contains(['.', 'e', 'E', 'n', 'i']) {
        s
    } else {
        format!("{s}.0")
    }
}

fn header(w: &mut IndentWriter, cx: &Cx) {
    for l in cddlc_codegen::header_comment(cx.opts, cddlc_codegen::CommentStyle::DashDash) {
        w.line(&l);
    }
    w.line(&format!(
        "-- Format: {}; Lua 5.3+",
        if cx.json() {
            "JSON (RFC 8259)"
        } else {
            "CBOR (RFC 8949)"
        }
    ));
    if cx.opts.dcbor {
        w.line("-- Encoding: deterministic (dCBOR)");
    }
}

fn doc(w: &mut IndentWriter, d: Option<&str>, fallback: &str) {
    match d {
        Some(text) if !text.trim().is_empty() => {
            for (i, l) in text.lines().enumerate() {
                let prefix = if i == 0 { "---" } else { "--" };
                if l.trim().is_empty() {
                    w.line(prefix);
                } else {
                    w.line(&format!("{prefix} {l}"));
                }
            }
        }
        _ => w.line(&format!("--- {fallback}")),
    }
}

// ── rockspec ──────────────────────────────────────────────────────────────────

fn emit_rockspec(cx: &Cx, dir: &str, file: &str) -> String {
    let mut s = String::new();
    s.push_str(&cddlc_codegen::header_text(
        cx.opts,
        cddlc_codegen::CommentStyle::DashDash,
    ));
    s.push_str(&format!(
        r#"rockspec_format = "3.0"
package = "{pkg}"
version = "0.1.0-1"
source = {{ url = "." }}
description = {{
  summary = "{name} types for {fmt}, @generated by cddlc",
}}
dependencies = {{
  "lua >= 5.3",
}}
test_dependencies = {{
  "busted",
}}
test = {{
  type = "busted",
}}
build = {{
  type = "builtin",
  modules = {{
    ["{modname}"] = "src/{file}.lua",
  }},
}}
"#,
        pkg = dir.to_lowercase(),
        name = cx.module.name,
        fmt = cx.format(),
        modname = cx.modname
    ));
    s
}

// ── Module ────────────────────────────────────────────────────────────────────

fn emit_module(cx: &Cx) -> String {
    let mut w = IndentWriter::new(2);
    header(&mut w, cx);
    w.blank();
    w.line(&format!(
        "--- The types of the {} CDDL schema, encoded and decoded as {}.",
        cx.module.name,
        cx.format()
    ));
    w.line(&format!("-- @module {}", cx.modname));
    w.line("local M = {}");
    w.blank();
    let mut s = w.finish();
    s.push_str(runtime::COMMON);
    s.push_str(if cx.json() {
        runtime::JSON
    } else {
        runtime::CBOR
    });
    if cx.opts.dcbor && !cx.json() {
        s.push_str("\nR.dcbor = true\n");
    }
    s.push_str(&regexps(cx.module));
    let mut w = IndentWriter::new(2);
    w.blank();
    w.line("-- ── Types ─────────────────────────────────────────────────────────────────────");
    for (_, def) in &cx.module.types {
        w.blank();
        match def {
            TypeDef::Struct(st) => emit_struct(&mut w, cx, st),
            TypeDef::Enum(e) => emit_enum(&mut w, cx, e),
            TypeDef::Array(a) => emit_array(&mut w, cx, a),
            TypeDef::Alias(a) => emit_alias(&mut w, cx, a),
            TypeDef::Map(m) => emit_table(&mut w, cx, m),
        }
    }
    w.blank();
    w.line("return M");
    s.push_str(&w.finish());
    s
}

/// The type table, with its metatable fields for instances.
fn open_type(w: &mut IndentWriter, t: &str, instances: bool) {
    w.line(&format!("M.{t} = {{}}"));
    if instances {
        w.line(&format!("M.{t}.__index = M.{t}"));
        w.line(&format!("M.{t}.__name = {}", lua_str(t)));
    }
    w.blank();
}

/// `encode` / `decode`, shared by every type.
fn emit_encode_decode(w: &mut IndentWriter, cx: &Cx, t: &str) {
    let f = cx.format();
    w.blank();
    w.line(&format!(
        "--- Encodes a {t} as {f}; raises an error if it breaks a constraint."
    ));
    w.line(&format!(
        "function M.{t}.encode(v) return R.encode(M.{t}.to_raw(v)) end"
    ));
    w.blank();
    w.line(&format!(
        "--- Decodes a {t} from {f}; raises an error on invalid input."
    ));
    w.line(&format!(
        "function M.{t}.decode(data) return M.{t}.from_raw(R.decode(data)) end"
    ));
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

fn is_repeated(occ: &Occurrence) -> bool {
    matches!(
        occ,
        Occurrence::ZeroOrMore { .. } | Occurrence::OneOrMore { .. } | Occurrence::Bounded { .. }
    )
}

/// A Lua expression for `x`'s item.
fn to_raw(ty: &TypeRef, x: &str) -> String {
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => format!("R.uint({x})"),
            Primitive::Int => format!("R.int({x})"),
            Primitive::Float16 => format!("R.f16({x})"),
            Primitive::Float32 => format!("R.f32({x})"),
            Primitive::Float64 | Primitive::Float => format!("R.f64({x})"),
            Primitive::Bool => format!("R.bool({x})"),
            Primitive::Tstr => format!("R.text({x})"),
            Primitive::Bstr => format!("R.bytes({x})"),
            // Already an item (dgtlrift/cddlc#178).
            Primitive::Any => x.to_owned(),
            Primitive::Null | Primitive::Undefined => "R.null()".into(),
        },
        TypeRef::Named(n) => format!("M.{}.to_raw({x})", lua_type_name(n)),
        TypeRef::Tagged(tag, inner) => {
            format!("R.tag({}, {})", lua_int(tag.0 as i128), to_raw(inner, x))
        }
        // One type or `null`: the type's item unless it's `M.null`
        // (dgtlrift/cddlc#224).
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "(function(x) if x == M.null then return R.null() end return {} end)({x})",
            to_raw(or_null(cs).unwrap(), "x")
        ),
        // A Lua string is text or bytes: with `bstr` and no `tstr`, bytes
        // (`bstr / int / nil`, RFC 9053's `nonce`; dgtlrift/cddlc#505).
        TypeRef::Choice(cs) if bytes_only(cs) => {
            format!("R.from_lua_as({x}, {}, true)", uint_only(cs))
        }
        TypeRef::Choice(cs) if uint_only(cs) => format!("R.from_lua_u({x})"),
        TypeRef::Choice(_) => format!("R.from_lua({x})"),
    }
}

/// A choice of primitives with `bstr` and no `tstr` (or `any`): a Lua string
/// there is a byte string.
fn bytes_only(cs: &[TypeRef]) -> bool {
    cs.iter().all(
        |t| matches!(t, TypeRef::Primitive(p) if !matches!(p, Primitive::Tstr | Primitive::Any)),
    ) && cs
        .iter()
        .any(|t| matches!(t, TypeRef::Primitive(Primitive::Bstr)))
}

/// A choice of primitives whose only integer is `uint` (`bool / uint`): a
/// negative Lua integer there is a uint above 2^63 (dgtlrift/cddlc#500). A
/// named alternative might be an `int`, so it isn't one of these.
fn uint_only(cs: &[TypeRef]) -> bool {
    cs.iter().all(
        |t| matches!(t, TypeRef::Primitive(p) if !matches!(p, Primitive::Int | Primitive::Any)),
    ) && cs
        .iter()
        .any(|t| matches!(t, TypeRef::Primitive(Primitive::Uint)))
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

/// A Lua expression reading the item `item` as a value of `ty`, its kind checked.
fn from_raw(ty: &TypeRef, item: &str, at: &str) -> String {
    let at_lit = lua_str(at);
    match ty {
        // The item as `decode` read it (dgtlrift/cddlc#178).
        TypeRef::Primitive(Primitive::Any) => item.to_owned(),
        TypeRef::Primitive(p) => {
            let f = match p {
                Primitive::Any => unreachable!(),
                Primitive::Uint => "as_uint",
                Primitive::Int => "as_int",
                Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
                    "as_float"
                }
                Primitive::Bool => "as_bool",
                Primitive::Tstr => "as_text",
                Primitive::Bstr => "as_bytes",
                Primitive::Null | Primitive::Undefined => "as_null",
            };
            format!("R.{f}({item}, {at_lit})")
        }
        TypeRef::Named(n) => format!("M.{}.from_raw({item})", lua_type_name(n)),
        TypeRef::Tagged(tag, inner) => from_raw(
            inner,
            &format!("R.untag({item}, {}, {at_lit})", lua_int(tag.0 as i128)),
            at,
        ),
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "(function(x) if x.k == \"null\" then return M.null end return {} end)({item})",
            from_raw(or_null(cs).unwrap(), "x", at)
        ),
        // A choice with a named or tagged type: the first alternative that
        // reads the item (RFC 8727).
        TypeRef::Choice(cs)
            if cs
                .iter()
                .any(|c| matches!(c, TypeRef::Named(_) | TypeRef::Tagged(..))) =>
        {
            let alts: Vec<String> = cs
                .iter()
                .map(|c| format!("function(x) return {} end", from_raw(c, "x", at)))
                .collect();
            format!("R.first_of({item}, {{ {} }})", alts.join(", "))
        }
        // A choice of primitives: the item's own value, if it is one of
        // their kinds (dgtlrift/cddlc#505).
        TypeRef::Choice(cs) => match choice_kinds(cs) {
            Some(kinds) => {
                let set: Vec<String> = kinds.iter().map(|k| format!("{k} = true")).collect();
                format!(
                    "R.to_lua(R.of_kind({item}, {{ {} }}, {}, {at_lit}))",
                    set.join(", "),
                    lua_str(&cddlc_codegen::cddl_type_text(ty))
                )
            }
            None => format!("R.to_lua({item})"),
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

/// A statement checking the Lua value `x` has `ty`'s Lua type (and, for a named
/// type, its constraints).
fn want(ty: &TypeRef, x: &str, at: &str) -> String {
    let at_lit = lua_str(at);
    match ty {
        TypeRef::Primitive(p) => {
            let f = match p {
                Primitive::Uint | Primitive::Int => "want_integer",
                Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
                    "want_number"
                }
                Primitive::Bool => "want_boolean",
                Primitive::Tstr => "want_text",
                Primitive::Bstr => "want_string",
                Primitive::Any => "want_item",
                Primitive::Null | Primitive::Undefined => "want_null",
            };
            format!("R.{f}({x}, {at_lit})")
        }
        TypeRef::Named(n) => format!("M.{}.validate({x})", lua_type_name(n)),
        TypeRef::Tagged(_, inner) => want(inner, x, at),
        TypeRef::Choice(cs) if or_null(cs).is_some() => format!(
            "if {x} ~= M.null then {} end",
            want(or_null(cs).unwrap(), x, at)
        ),
        TypeRef::Choice(_) => format!("R.from_lua({x})"),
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
        LiteralValue::Bytes(_) => matches!(p, Primitive::Bstr | Primitive::Any),
        LiteralValue::Null => false,
    }
}

fn lua_literal(v: &LiteralValue) -> Option<String> {
    Some(match v {
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Text(s) => lua_str(s),
        LiteralValue::Uint(n) => lua_int(*n as i128),
        LiteralValue::Int(n) => lua_int(*n as i128),
        LiteralValue::Float(f) => lua_float(*f),
        LiteralValue::Bytes(b) => lua_bytes(b),
        LiteralValue::Null => return None,
    })
}

/// A Lua boolean expression that holds when `x` (a value of primitive `p`)
/// meets the constraint, or `None` when it does not apply.
fn lua_check(c: &Constraint, p: &Primitive, x: &str) -> Option<String> {
    // `#` counts bytes: CDDL's .size on text is its UTF-8 length.
    let len_ok = matches!(p, Primitive::Tstr | Primitive::Bstr);
    let is_uint = matches!(p, Primitive::Uint);
    let numeric = matches!(p, Primitive::Uint | Primitive::Int) || is_float(p);
    // A uint above 2^63 is a negative Lua integer: compare unsigned.
    let ge = |lo: i128| {
        if is_uint {
            format!("R.ule({}, {x})", lua_int(lo))
        } else {
            format!("{x} >= {}", lua_int(lo))
        }
    };
    let le = |hi: i128, inclusive: bool| match (is_uint, inclusive) {
        (true, true) => format!("R.ule({x}, {})", lua_int(hi)),
        (true, false) => format!("math.ult({x}, {})", lua_int(hi)),
        (false, true) => format!("{x} <= {}", lua_int(hi)),
        (false, false) => format!("{x} < {}", lua_int(hi)),
    };
    let join = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join(" and "));
    match c {
        Constraint::SizeExact(n) if len_ok => Some(format!("#{x} == {n}")),
        Constraint::SizeRange { min, max } if len_ok => {
            let mut parts = Vec::new();
            if let Some(lo) = min {
                parts.push(format!("#{x} >= {lo}"));
            }
            if let Some(hi) = max {
                parts.push(format!("#{x} <= {hi}"));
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
                // No uint is at or below a negative bound.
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
            // No int reaches a lower bound past i64::MAX; every int is below such an upper one.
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
                parts.push(format!("{x} {ge} {}", lua_float(*lo)));
            }
            if let Some(hi) = max {
                parts.push(format!("{x} {le} {}", lua_float(*hi)));
            }
            join(parts)
        }
        Constraint::Eq(v) if literal_fits(v, p) => lua_literal(v).map(|l| format!("{x} == {l}")),
        Constraint::Ne(v) if literal_fits(v, p) => lua_literal(v).map(|l| format!("{x} ~= {l}")),
        // `.bits` (dgtlrift/cddlc#107): no bit outside the mask is set.
        Constraint::Bits(bits) if is_uint => Some(format!(
            "({x} & ~{}) == 0",
            lua_int(cddlc_codegen::bits_mask_u64(bits) as i128)
        )),
        // `.regexp` (dgtlrift/cddlc#351), on the table `regexps` wrote.
        Constraint::Regexp {
            pattern,
            hook: None,
        } if matches!(p, Primitive::Tstr) => cddlc_codegen::RegexpDfa::new(pattern)
            .map(|_| format!("_re_ok(_re.{}, {x})", cddlc_codegen::regexp_name(pattern))),
        Constraint::Bits(bits) if matches!(p, Primitive::Bstr) => {
            let m = cddlc_codegen::bits_mask_bytes(bits)
                .iter()
                .map(|b| b.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!(
                "(function(s) local m = {{ {m} }} for i = 1, #s do if (s:byte(i) & ~(m[i] or 0)) ~= 0 then return false end end return true end)({x})"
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

/// Each `.regexp` the module checks, as a table, and the function matching
/// all of a text against one (dgtlrift/cddlc#351): Lua's patterns aren't
/// regular expressions, so the tables are those `cddlc validate`'s engine
/// builds, over the text's bytes.
fn regexps(module: &IrModule) -> String {
    let res = cddlc_codegen::module_regexps(module);
    if res.is_empty() {
        return String::new();
    }
    let mut w = IndentWriter::new(2);
    w.blank();
    w.line("-- `.regexp`: whether all of the text matches, run on the pattern's table.");
    w.line("local _re = {}");
    w.line("local function _re_ok(t, s)");
    w.indent();
    w.line("local st, k, cls, tr = 1, t.k, t.cls, t.tr");
    w.line("for i = 1, #s do");
    w.indent();
    w.line("st = tr[st * k + cls[s:byte(i) + 1] + 1]");
    w.line("if st == 0 then return false end");
    w.dedent();
    w.line("end");
    w.line("return t.acc[st + 1]");
    w.dedent();
    w.line("end");
    for (name, pattern, d) in &res {
        w.line(&format!("-- {}", pattern.replace(['\n', '\r'], " ")));
        w.line(&format!(
            "_re.{name} = {{ k = {}, cls = {{{}}}, tr = {{{}}}, acc = {{{}}} }}",
            d.classes,
            d.class_list(),
            d.trans_list(),
            d.accept_list("true", "false")
        ));
    }
    w.finish()
}

fn literal_text(v: &LiteralValue) -> String {
    match v {
        LiteralValue::Text(s) => format!("{s:?}"),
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

fn emit_checks(w: &mut IndentWriter, ty: &TypeRef, constraints: &[Constraint], x: &str, at: &str) {
    let Some(p) = base_primitive(ty) else { return };
    for c in constraints {
        if let Some(check) = lua_check(c, p, x) {
            w.line(&format!(
                "if not ({check}) then R.fail({}, {}) end",
                lua_str(at),
                lua_str(&describe(c))
            ));
        }
    }
}

/// The constraint checks on a member just read, `x`: a failure is the item
/// read last, the member's (dgtlrift/cddlc#164).
fn checks_decoded(ty: &TypeRef, constraints: &[Constraint], x: &str, at: &str) -> Vec<String> {
    let Some(p) = base_primitive(ty) else {
        return Vec::new();
    };
    constraints
        .iter()
        .filter_map(|c| {
            lua_check(c, p, x).map(|check| {
                format!(
                    "if not ({check}) then R.violated({}, {}) end",
                    lua_str(at),
                    lua_str(&describe(c))
                )
            })
        })
        .collect()
}

/// `{m} = {read}`, then the member's constraint checks.
fn emit_read_checked(w: &mut IndentWriter, f: &FieldDef, m: &str, read: &str, at: &str) {
    w.line(&format!("{m} = {read}"));
    for c in checks_decoded(&f.ty, &f.constraints, m, at) {
        w.line(&c);
    }
}

/// `if {cond} then {m} = {read} end`, with the member's constraint checks.
fn emit_optional_read(
    w: &mut IndentWriter,
    f: &FieldDef,
    cond: &str,
    m: &str,
    read: &str,
    at: &str,
) {
    let checks = checks_decoded(&f.ty, &f.constraints, m, at);
    if checks.is_empty() {
        w.line(&format!("if {cond} then {m} = {read} end"));
        return;
    }
    w.line(&format!("if {cond} then"));
    w.indent();
    w.line(&format!("{m} = {read}"));
    for c in checks {
        w.line(&c);
    }
    w.dedent();
    w.line("end");
}

// ── Struct ────────────────────────────────────────────────────────────────────

fn struct_fields<'a>(s: &'a StructDef, cx: &Cx) -> Vec<&'a FieldDef> {
    let mut fs: Vec<_> = s.fields.iter().collect();
    if cx.opts.dcbor {
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
    }
    fs
}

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

/// Whether a member with computed keys holds a list of { key, value } pairs
/// rather than a table from text key to value: when its keys aren't text, or
/// when the map has several such members (dgtlrift/cddlc#136).
fn rest_pairs(cx: &Cx, s: &StructDef, r: &cddlc_ir::MapRest) -> bool {
    !s.more_rests.is_empty() || !rest_text(cx, r)
}

/// The named members' keys by type, as Lua tables: texts, and integers.
fn typed_named_keys(s: &StructDef) -> (String, String) {
    let mut texts = Vec::new();
    let mut ints = Vec::new();
    for f in &s.fields {
        match &f.key {
            cddlc_ir::FieldKey::Text(t) => texts.push(lua_str(t)),
            cddlc_ir::FieldKey::Int(i) => ints.push(lua_int(*i as i128)),
            cddlc_ir::FieldKey::Uint(u) => ints.push(lua_int(*u as i128)),
        }
    }
    (
        format!("{{ {} }}", texts.join(", ")),
        format!("{{ {} }}", ints.join(", ")),
    )
}

fn emit_struct(w: &mut IndentWriter, cx: &Cx, s: &StructDef) {
    let t = lua_type_name(&s.name);
    doc(w, s.doc.as_deref(), &format!("The {} map.", s.name));
    if s.deprecated {
        w.line("-- @deprecated");
    }
    let members: Vec<String> = s
        .fields
        .iter()
        .map(|f| {
            let opt = if matches!(f.occurrence, Occurrence::Optional) {
                " (optional)"
            } else {
                ""
            };
            format!("-- @field {} {}{opt}", lua_member_name(&f.name), f.name)
        })
        .collect();
    for m in members {
        w.line(&m);
    }
    for r in s.rest.iter().chain(&s.more_rests) {
        let what = if !rest_pairs(cx, s, r) {
            "a table from text key to value"
        } else {
            // Keys of their own type (an integer, a choice), which a table
            // can't key reliably (dgtlrift/cddlc#181); with several members
            // with computed keys, each holds its entries in wire order
            // (dgtlrift/cddlc#136).
            "a list of { key, value } pairs"
        };
        w.line(&format!(
            "-- @field {} the map's other entries: {what} (optional)",
            lua_member_name(&r.name)
        ));
    }
    open_type(w, &t, true);

    w.line(&format!("--- Makes a {t} from a table of its members."));
    w.line(&format!(
        "function M.{t}.new(t) return setmetatable(t or {{}}, M.{t}) end"
    ));
    w.blank();

    // validate
    w.line("--- Checks every member's type and CDDL constraints; raises an error if one fails.");
    w.line(&format!("function M.{t}.validate(v)"));
    w.indent();
    w.line(&format!("R.want_table(v, {})", lua_str(&t)));
    for f in &s.fields {
        let m = format!("v.{}", lua_member_name(&f.name));
        let at = format!("{t}.{}", f.name);
        match &f.occurrence {
            Occurrence::Optional => {
                w.line(&format!("if {m} ~= nil then"));
                w.indent();
                w.line(&want(&f.ty, &m, &at));
                emit_checks(w, &f.ty, &f.constraints, &m, &at);
                w.dedent();
                w.line("end");
            }
            o if is_repeated(o) => {
                w.line(&format!("R.want_table({m}, {})", lua_str(&at)));
                w.line(&format!(
                    "for _, x in ipairs({m}) do {} end",
                    want(&f.ty, "x", &at)
                ));
            }
            _ => {
                w.line(&format!(
                    "if {m} == nil then R.fail({}, \"missing\") end",
                    lua_str(&at)
                ));
                w.line(&want(&f.ty, &m, &at));
                emit_checks(w, &f.ty, &f.constraints, &m, &at);
            }
        }
    }
    // The map's other entries (dgtlrift/cddlc#82): text keys no member has.
    for r in s.rest.iter().chain(&s.more_rests) {
        let m = format!("v.{}", lua_member_name(&r.name));
        // Each of several members has its fewest and most entries
        // (dgtlrift/cddlc#136).
        if !s.more_rests.is_empty() {
            let (min, max) = cddlc_ir::member_bounds(&r.occurrence);
            let at = lua_str(&format!("{t}.{}", r.name));
            if min > 0 {
                w.line(&format!(
                    "if {m} == nil or #{m} < {min} then R.fail({at}, \"needs at least {min} entries, got \" .. ({m} and #{m} or 0)) end"
                ));
            }
            if let Some(max) = max {
                w.line(&format!(
                    "if {m} ~= nil and #{m} > {max} then R.fail({at}, \"has more than {max} entries\") end"
                ));
            }
        }
        let at = format!("{t}.{}", r.name);
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| {
                format!(
                    "[{}] = true",
                    lua_str(&cddlc_codegen::field_key_json(&f.key))
                )
            })
            .collect();
        w.line(&format!("if {m} ~= nil then"));
        w.indent();
        w.line(&format!("R.want_table({m}, {})", lua_str(&at)));
        if !rest_pairs(cx, s, r) {
            w.line(&format!("local named = {{ {} }}", named.join(", ")));
            w.line(&format!("for k, x in pairs({m}) do"));
            w.indent();
            w.line(&format!(
                "R.want_text(k, {})",
                lua_str(&format!("{at} key"))
            ));
            w.line(&format!("if named[k] then R.fail({}, \"other entry \" .. k .. \" is a named member's key\") end", lua_str(&at)));
            w.line(&want(&r.val_ty, "x", &format!("{at} value")));
            w.dedent();
            w.line("end");
        } else {
            let (texts, ints) = typed_named_keys(s);
            w.line(&format!("for _, p in ipairs({m}) do"));
            w.indent();
            w.line(&format!(
                "R.want_table(p, {})",
                lua_str(&format!("{at} entry"))
            ));
            w.line(&want(&r.key_ty, "p[1]", &format!("{at} key")));
            w.line(&format!(
                "if R.is_named_key({}, {texts}, {ints}) then R.fail({}, \"other entry is a named member's key\") end",
                to_raw(&r.key_ty, "p[1]"),
                lua_str(&at)
            ));
            w.line(&want(&r.val_ty, "p[2]", &format!("{at} value")));
            w.dedent();
            w.line("end");
        }
        w.dedent();
        w.line("end");
    }
    w.dedent();
    w.line("end");
    w.blank();

    if s.encoding == cddlc_ir::StructEncoding::Array {
        emit_record_raw(w, cx, s, &t);
        emit_encode_decode(w, cx, &t);
        return;
    }

    // to_raw
    w.line(&format!(
        "--- A {t} as an item, its members in schema order."
    ));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    w.line("local m = {}");
    for f in struct_fields(s, cx) {
        let m = format!("v.{}", lua_member_name(&f.name));
        // An integer key is an integer item; JSON's keys are text
        // (dgtlrift/cddlc#176).
        let key = match &f.key {
            cddlc_ir::FieldKey::Text(t) => lua_str(t),
            _ if cx.json() => lua_str(&cddlc_codegen::field_key_json(&f.key)),
            // Above 2^63, its 64-bit pattern as a uint (dgtlrift/cddlc#500).
            cddlc_ir::FieldKey::Uint(n) => format!("R.uint({})", lua_int(*n as i128)),
            other => format!("R.int({})", cddlc_codegen::field_key_json(other)),
        };
        match &f.occurrence {
            Occurrence::Optional => w.line(&format!(
                "if {m} ~= nil then m[#m + 1] = {{ {key}, {} }} end",
                to_raw(&f.ty, &m)
            )),
            o if is_repeated(o) => {
                w.line("do");
                w.indent();
                w.line("local items = {}");
                w.line(&format!(
                    "for i, x in ipairs({m}) do items[i] = {} end",
                    to_raw(&f.ty, "x")
                ));
                w.line(&format!("m[#m + 1] = {{ {key}, R.array(items) }}"));
                w.dedent();
                w.line("end");
            }
            _ => w.line(&format!("m[#m + 1] = {{ {key}, {} }}", to_raw(&f.ty, &m))),
        }
    }
    for r in s.rest.iter().chain(&s.more_rests) {
        let m = format!("v.{}", lua_member_name(&r.name));
        w.line(&format!("if {m} ~= nil then"));
        w.indent();
        if !rest_pairs(cx, s, r) {
            w.line("local keys = {}");
            w.line(&format!("for k in pairs({m}) do keys[#keys + 1] = k end"));
            w.line("table.sort(keys)");
            w.line(&format!(
                "for _, k in ipairs(keys) do m[#m + 1] = {{ k, {} }} end",
                to_raw(&r.val_ty, &format!("{m}[k]"))
            ));
        } else {
            w.line(&format!(
                "for _, p in ipairs({m}) do m[#m + 1] = {{ {}, {} }} end",
                to_raw(&r.key_ty, "p[1]"),
                to_raw(&r.val_ty, "p[2]")
            ));
        }
        w.dedent();
        w.line("end");
    }
    match s.tagged {
        Some(tag) => w.line(&format!(
            "return R.tag({}, R.map(m))",
            lua_int(tag.0 as i128)
        )),
        None => w.line("return R.map(m)"),
    }
    w.dedent();
    w.line("end");
    w.blank();

    // from_raw
    w.line(&format!(
        "--- Reads a {t} from an item, checking each member's type and constraints."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    let raw = match s.tagged {
        Some(tag) => format!("R.untag(raw, {}, {})", lua_int(tag.0 as i128), lua_str(&t)),
        None => "raw".into(),
    };
    let typed = s.rest.as_ref().is_some_and(|r| rest_pairs(cx, s, r));
    if typed {
        // `1` and `"1"` may both be keys: the named members are those whose
        // keys match by type (dgtlrift/cddlc#181).
        let (texts, ints) = typed_named_keys(s);
        w.line(&format!("local whole = {raw}"));
        w.line(&format!(
            "local m = R.named_members(whole, {}, {texts}, {ints})",
            lua_str(&t)
        ));
    } else {
        w.line(&format!("local m = R.as_map({raw}, {})", lua_str(&t)));
    }
    w.line(&format!("local v = setmetatable({{}}, M.{t})"));
    // A map has only the members its schema gives it (RFC 8610 §3.5;
    // dgtlrift/cddlc#102), unless it has other entries.
    if s.rest.is_none() {
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| {
                format!(
                    "[{}] = true",
                    lua_str(&cddlc_codegen::field_key_json(&f.key))
                )
            })
            .collect();
        w.line(&format!(
            "for k in pairs(m) do if not ({{ {} }})[k] then R.unknown(m, k, {}) end end",
            named.join(", "),
            lua_str(&t)
        ));
    }
    for f in &s.fields {
        let m = format!("v.{}", lua_member_name(&f.name));
        let key = lua_str(&cddlc_codegen::field_key_json(&f.key));
        let at = format!("{t}.{}", cddlc_codegen::field_key_json(&f.key));
        match &f.occurrence {
            Occurrence::Optional => {
                // A present `nil` member is null; for any other type null means absent.
                let is_null = matches!(
                    base_primitive(&f.ty),
                    Some(Primitive::Null | Primitive::Undefined)
                );
                let cond = if is_null {
                    format!("m[{key}] ~= nil")
                } else {
                    format!("R.present(m, {key})")
                };
                emit_optional_read(
                    w,
                    f,
                    &cond,
                    &m,
                    &from_raw(&f.ty, &format!("m[{key}]"), &at),
                    &at,
                );
            }
            o if is_repeated(o) => {
                w.line(&format!("{m} = {{}}"));
                w.line(&format!("if R.present(m, {key}) then"));
                w.line(&format!(
                    "  for i, x in ipairs(R.as_array(m[{key}], {})) do {m}[i] = {} end",
                    lua_str(&at),
                    from_raw(&f.ty, "x", &at)
                ));
                w.line("end");
            }
            _ => emit_read_checked(
                w,
                f,
                &m,
                &from_raw(
                    &f.ty,
                    &format!("R.required(m, {key}, {})", lua_str(&t)),
                    &at,
                ),
                &at,
            ),
        }
    }
    // Keys no member has are the map's other entries; none leaves the member nil.
    if let Some(r) = &s.rest {
        let named: Vec<String> = s
            .fields
            .iter()
            .map(|f| {
                format!(
                    "[{}] = true",
                    lua_str(&cddlc_codegen::field_key_json(&f.key))
                )
            })
            .collect();
        let field = format!("v.{}", lua_member_name(&r.name));
        if typed {
            let (texts, ints) = typed_named_keys(s);
            if !s.more_rests.is_empty() {
                w.line("R.wire_order[v] = {}");
            }
            w.line("for _, p in ipairs(whole.v) do");
            w.indent();
            w.line(&format!(
                "if not R.is_named_key(p[1], {texts}, {ints}) then"
            ));
            w.indent();
            if !s.more_rests.is_empty() {
                emit_routed_rests(w, s, &t);
            } else {
                w.line(&format!("{field} = {field} or {{}}"));
                w.line(&format!(
                "{field}[#{field} + 1] = {{ R.other_key(function() return {} end, p[2], {}), {} }}",
                from_raw(&r.key_ty, "p[1]", &format!("{t} key")),
                lua_str(&format!("no other members ({t})")),
                from_raw(&r.val_ty, "p[2]", &format!("{t} value"))
            ));
            }
            w.dedent();
            w.line("end");
            w.dedent();
            w.line("end");
            w.line(&format!("M.{t}.validate(v)"));
            w.line("return v");
            w.dedent();
            w.line("end");
            emit_encode_decode(w, cx, &t);
            if !s.more_rests.is_empty() {
                emit_wire_order(w, s, &t);
            }
            return;
        }
        w.line(&format!("local named = {{ {} }}", named.join(", ")));
        w.line("for k, x in pairs(m) do");
        w.indent();
        w.line("if not named[k] then");
        w.indent();
        w.line(&format!("{field} = {field} or {{}}"));
        w.line(&format!(
            "{field}[k] = {}",
            from_raw(&r.val_ty, "x", &format!("{t} value"))
        ));
        w.dedent();
        w.line("end");
        w.dedent();
        w.line("end");
    }
    w.line(&format!("M.{t}.validate(v)"));
    w.line("return v");
    w.dedent();
    w.line("end");
    emit_encode_decode(w, cx, &t);
}

/// A map with several computed members' walk over its other entries in wire
/// order, with the member each went to (dgtlrift/cddlc#136).
fn emit_wire_order(w: &mut IndentWriter, s: &StructDef, t: &str) {
    let members: Vec<String> = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| lua_member_name(&r.name))
        .collect();
    w.blank();
    w.line("--- The order v's other entries were decoded in: a list of { member, index },");
    w.line("--- the member's name and the entry's place in its list; empty for a value");
    w.line("--- built in code. It is kept beside v, not in it, so comparisons leave it out.");
    w.line(&format!("function M.{t}.other_order(v)"));
    w.line("    return R.wire_order[v] or {}");
    w.line("end");
    w.blank();
    w.line("--- v's other entries as { member = name, key = k, value = x }: in the order they");
    w.line("--- were decoded, then those added since, each member's in turn.");
    w.line(&format!("function M.{t}.others(v)"));
    w.indent();
    w.line("local out, seen = {}, {}");
    w.line(&format!("for _, o in ipairs(M.{t}.other_order(v)) do"));
    w.indent();
    w.line("local list = v[o[1]]");
    w.line("local id = o[1] .. \"#\" .. o[2]");
    w.line("if list and list[o[2]] and not seen[id] then");
    w.line("    seen[id] = true");
    w.line("    out[#out + 1] = { member = o[1], key = list[o[2]][1], value = list[o[2]][2] }");
    w.line("end");
    w.dedent();
    w.line("end");
    w.line(&format!(
        "for _, name in ipairs({{ {} }}) do",
        members
            .iter()
            .map(|m| lua_str(m))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    w.indent();
    w.line("for i, e in ipairs(v[name] or {}) do");
    w.line("    if not seen[name .. \"#\" .. i] then out[#out + 1] = { member = name, key = e[1], value = e[2] } end");
    w.line("end");
    w.dedent();
    w.line("end");
    w.line("return out");
    w.dedent();
    w.line("end");
}

/// Reads entry `p`, which no named member takes, into the first member with
/// computed keys, in schema order, whose key type it matches and that has room
/// for it (dgtlrift/cddlc#136); one no member takes is an error. Each member's
/// fewest entries are `validate`'s to check.
fn emit_routed_rests(w: &mut IndentWriter, s: &StructDef, t: &str) {
    w.line("local taken = false");
    w.line("local order = R.wire_order[v]");
    for r in s.rest.iter().chain(&s.more_rests) {
        let field = format!("v.{}", lua_member_name(&r.name));
        let room = match cddlc_ir::member_bounds(&r.occurrence).1 {
            Some(max) => format!("not taken and ({field} == nil or #{field} < {max})"),
            None => "not taken".into(),
        };
        w.line(&format!("if {room} then"));
        w.indent();
        w.line(&format!(
            "local ok, k = pcall(function() return {} end)",
            from_raw(&r.key_ty, "p[1]", &format!("{t} key"))
        ));
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: String = r
            .key_constraints
            .iter()
            .filter_map(|c| lua_check(c, &Primitive::Tstr, "k"))
            .map(|c| format!(" and {c}"))
            .collect();
        w.line(&format!("if ok{key_ok} then"));
        w.indent();
        w.line(&format!("{field} = {field} or {{}}"));
        w.line(&format!(
            "{field}[#{field} + 1] = {{ k, {} }}",
            from_raw(&r.val_ty, "p[2]", &format!("{t} value"))
        ));
        w.line(&format!(
            "order[#order + 1] = {{ {}, #{field} }}",
            lua_str(&lua_member_name(&r.name))
        ));
        w.line("taken = true");
        w.dedent();
        w.line("end");
        w.dedent();
        w.line("end");
    }
    let expected = lua_str(&format!("no other members ({t})"));
    w.line(&format!(
        "if not taken then R.fail({expected}, \"found \" .. R.kind_name(p[2]), p[2], {expected}) end"
    ));
}

/// A record's `to_raw` / `from_raw` (RFC 8610 §3.4): an array of the members'
/// values, in order. Optional members come last: those present are written up
/// to the first absent one, and one set after an absent one is an error.
fn emit_record_raw(w: &mut IndentWriter, _cx: &Cx, s: &StructDef, t: &str) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_raw_matched(w, s, t);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_raw_repeated(w, s, ri, t);
        return;
    }
    w.line(&format!(
        "--- A {t} as an array item, its members in order."
    ));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    w.line("local a = {}");
    let mut gap = false;
    for f in &s.fields {
        let m = format!("v.{}", lua_member_name(&f.name));
        if f.occurrence.is_required() {
            w.line(&format!("a[#a + 1] = {}", to_raw(&f.ty, &m)));
        } else {
            if !gap {
                w.line("local gap = false");
                gap = true;
            }
            w.line(&format!("if {m} ~= nil then"));
            w.indent();
            w.line(&format!(
                "if gap then R.fail({}, \"set, but an optional member before it isn't\") end",
                lua_str(&format!("{t}.{}", f.name))
            ));
            w.line(&format!("a[#a + 1] = {}", to_raw(&f.ty, &m)));
            w.dedent();
            w.line("else gap = true end");
        }
    }
    match s.tagged {
        Some(tag) => w.line(&format!(
            "return R.tag({}, R.array(a))",
            lua_int(tag.0 as i128)
        )),
        None => w.line("return R.array(a)"),
    }
    w.dedent();
    w.line("end");
    w.blank();

    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    w.line(&format!(
        "--- Reads a {t} from an array item, checking each member's type and constraints."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    let raw = match s.tagged {
        Some(tag) => format!("R.untag(raw, {}, {})", lua_int(tag.0 as i128), lua_str(t)),
        None => "raw".into(),
    };
    w.line(&format!("local a = R.as_array({raw}, {})", lua_str(t)));
    w.line(&format!(
        "if #a < {required} or #a > {} then",
        s.fields.len()
    ));
    w.indent();
    let want = if required == s.fields.len() {
        required.to_string()
    } else {
        format!("{required} to {}", s.fields.len())
    };
    w.line(&format!(
        "R.fail({}, \"expected {want} items, got \" .. #a, R.whole[a], \"{want} items\")",
        lua_str(t)
    ));
    w.dedent();
    w.line("end");
    w.line(&format!("local v = setmetatable({{}}, M.{t})"));
    // One optional member before required ones: present when the array holds
    // every member; those after it move down one when it's absent
    // (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);
    for (i, f) in s.fields.iter().enumerate() {
        let m = format!("v.{}", lua_member_name(&f.name));
        let at = format!("{t}.{}", f.name);
        let item = match &before {
            Some(b) if b[i] > 0 => {
                let x = required + b[i];
                format!("a[(#a >= {x}) and {} or ({} - ({x} - #a))]", i + 1, i + 1)
            }
            _ => format!("a[{}]", i + 1),
        };
        let read = from_raw(&f.ty, &item, &at);
        if f.occurrence.is_required() {
            emit_read_checked(w, f, &m, &read, &at);
        } else {
            let cond = match &before {
                Some(b) => format!("#a > {}", required + b[i]),
                None => format!("{item} ~= nil"),
            };
            emit_optional_read(w, f, &cond, &m, &read, &at);
        }
    }
    w.line(&format!("M.{t}.validate(v)"));
    w.line("return v");
    w.dedent();
    w.line("end");
}

/// Fails unless a repeated member's item count, `n`, is within its bounds
/// (dgtlrift/cddlc#134).
/// When decoding, `item` is the array's item, which a failure is.
fn emit_lua_repeat_check(
    w: &mut IndentWriter,
    t: &str,
    f: &cddlc_ir::FieldDef,
    n: &str,
    item: Option<&str>,
) {
    let (min, max) = cddlc_codegen::repeat_bounds(&f.occurrence);
    let at = lua_str(&format!("{t}.{}", f.name));
    let item = item.map(|i| format!(", {i}")).unwrap_or_default();
    if min > 0 {
        w.line(&format!(
            "if {n} < {min} then R.fail({at}, \"needs at least {min} items, got \" .. {n}{item}) end"
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if {n} > {max} then R.fail({at}, \"has more than {max} items, got \" .. {n}{item}) end"
        ));
    }
}

/// A record matched by type (dgtlrift/cddlc#134): every present item, in
/// order; `R.match` says which items each member takes, an item fitting a
/// member when it reads as the member's type and meets its controls.
fn emit_record_raw_matched(w: &mut IndentWriter, s: &StructDef, t: &str) {
    w.line(&format!(
        "--- A {t} as an array item, its members in order."
    ));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    for f in s.fields.iter().filter(|f| f.occurrence.is_repeated()) {
        emit_lua_repeat_check(w, t, f, &format!("#v.{}", lua_member_name(&f.name)), None);
    }
    w.line("local a = {}");
    for f in &s.fields {
        let m = format!("v.{}", lua_member_name(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "for _, x in ipairs({m}) do a[#a + 1] = {} end",
                to_raw(&f.ty, "x")
            ));
        } else if f.occurrence.is_required() {
            w.line(&format!("a[#a + 1] = {}", to_raw(&f.ty, &m)));
        } else {
            w.line(&format!(
                "if {m} ~= nil then a[#a + 1] = {} end",
                to_raw(&f.ty, &m)
            ));
        }
    }
    match s.tagged {
        Some(tag) => w.line(&format!(
            "return R.tag({}, R.array(a))",
            lua_int(tag.0 as i128)
        )),
        None => w.line("return R.array(a)"),
    }
    w.dedent();
    w.line("end");
    w.blank();

    w.line(&format!(
        "--- Reads a {t} from an array item, checking each member's type and constraints."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    let raw = match s.tagged {
        Some(tag) => format!("R.untag(raw, {}, {})", lua_int(tag.0 as i128), lua_str(t)),
        None => "raw".into(),
    };
    w.line(&format!("local a = R.as_array({raw}, {})", lua_str(t)));
    w.line("local tries = {");
    w.indent();
    for f in &s.fields {
        let at = format!("{t}.{}", f.name);
        w.line("function(x)");
        w.indent();
        w.line(&format!("local m = {}", from_raw(&f.ty, "x", &at)));
        emit_checks(w, &f.ty, &f.constraints, "m", &at);
        w.dedent();
        w.line("end,");
    }
    w.dedent();
    w.line("}");
    let bounds: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| match max {
            Some(m) => format!("{{ {min}, {m} }}"),
            None => format!("{{ {min}, nil }}"),
        })
        .collect();
    w.line(&format!(
        "local counts, stuck = R.match({{ {} }}, #a, function(m, i) return (pcall(tries[m], a[i])) end)",
        bounds.join(", ")
    ));
    let need: u64 = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|b| b.0)
        .sum();
    w.line("if not counts then");
    w.indent();
    w.line("if stuck > #a then");
    w.line(&format!(
        "  R.fail({}, \"expected at least {need} items, got \" .. #a, R.whole[a], \"at least {need} items\")",
        lua_str(t)
    ));
    w.line("end");
    w.line(&format!(
        "R.fail({}, \"item \" .. stuck .. \" is an item no member takes\", a[stuck], {})",
        lua_str(t),
        lua_str(&format!("an item a member of {} takes", s.name))
    ));
    w.dedent();
    w.line("end");
    w.line(&format!("local v = setmetatable({{}}, M.{t})"));
    w.line("local pos = 0");
    for (k, f) in s.fields.iter().enumerate() {
        let m = format!("v.{}", lua_member_name(&f.name));
        let at = format!("{t}.{}", f.name);
        let c = format!("counts[{}]", k + 1);
        if f.occurrence.is_repeated() {
            w.line(&format!("{m} = {{}}"));
            w.line(&format!(
                "for r = 1, {c} do {m}[r] = {} end",
                from_raw(&f.ty, "a[pos + r]", &at)
            ));
            w.line(&format!("pos = pos + {c}"));
        } else if f.occurrence.is_required() {
            emit_read_checked(w, f, &m, &from_raw(&f.ty, "a[pos + 1]", &at), &at);
            w.line("pos = pos + 1");
        } else {
            emit_optional_read(
                w,
                f,
                &format!("{c} > 0"),
                &m,
                &from_raw(&f.ty, "a[pos + 1]", &at),
                &at,
            );
            w.line(&format!("pos = pos + {c}"));
        }
    }
    w.line(&format!("M.{t}.validate(v)"));
    w.line("return v");
    w.dedent();
    w.line("end");
}

/// A record with a repeated member (`[primary, * extension, payload]`): the
/// member's items go inline, and the array's length says how many there are
/// (dgtlrift/cddlc#134).
fn emit_record_raw_repeated(w: &mut IndentWriter, s: &StructDef, ri: usize, t: &str) {
    let rf = &s.fields[ri];
    let fixed = s.fields.len() - 1;
    w.line(&format!(
        "--- A {t} as an array item, its members in order."
    ));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    emit_lua_repeat_check(w, t, rf, &format!("#v.{}", lua_member_name(&rf.name)), None);
    w.line("local a = {}");
    for f in &s.fields {
        let m = format!("v.{}", lua_member_name(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "for _, x in ipairs({m}) do a[#a + 1] = {} end",
                to_raw(&f.ty, "x")
            ));
        } else {
            w.line(&format!("a[#a + 1] = {}", to_raw(&f.ty, &m)));
        }
    }
    match s.tagged {
        Some(tag) => w.line(&format!(
            "return R.tag({}, R.array(a))",
            lua_int(tag.0 as i128)
        )),
        None => w.line("return R.array(a)"),
    }
    w.dedent();
    w.line("end");
    w.blank();

    w.line(&format!(
        "--- Reads a {t} from an array item, checking each member's type and constraints."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    let raw = match s.tagged {
        Some(tag) => format!("R.untag(raw, {}, {})", lua_int(tag.0 as i128), lua_str(t)),
        None => "raw".into(),
    };
    w.line(&format!("local a = R.as_array({raw}, {})", lua_str(t)));
    w.line(&format!(
        "if #a < {fixed} then R.fail({}, \"expected at least {fixed} items, got \" .. #a, R.whole[a]) end",
        lua_str(t)
    ));
    w.line(&format!("local reps = #a - {fixed}"));
    emit_lua_repeat_check(w, t, rf, "reps", Some("R.whole[a]"));
    w.line(&format!("local v = setmetatable({{}}, M.{t})"));
    for (i, f) in s.fields.iter().enumerate() {
        let m = format!("v.{}", lua_member_name(&f.name));
        let at = format!("{t}.{}", f.name);
        if f.occurrence.is_repeated() {
            w.line(&format!("{m} = {{}}"));
            w.line(&format!(
                "for k = 1, reps do {m}[k] = {} end",
                from_raw(&f.ty, &format!("a[{i} + k]"), &at)
            ));
        } else {
            let item = if i < ri {
                format!("a[{}]", i + 1)
            } else {
                format!("a[{i} + reps]")
            };
            emit_read_checked(w, f, &m, &from_raw(&f.ty, &item, &at), &at);
        }
    }
    w.line(&format!("M.{t}.validate(v)"));
    w.line("return v");
    w.dedent();
    w.line("end");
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

/// Whether an integer's constraints leave it only negative values: `nint`.
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { min: None, max: Some(m), .. } if *m < 0))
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

/// The `kind` of a variant: its PascalCase name.
pub fn lua_variant_kind(v: &str) -> String {
    to_pascal_case(v)
}

/// Whether a variant is `null` / `nil` (or `undefined`).
fn is_nil(v: &EnumVariant) -> bool {
    matches!(
        &v.ty,
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
    )
}

fn emit_enum(w: &mut IndentWriter, cx: &Cx, e: &EnumDef) {
    let t = lua_type_name(&e.name);
    let at = lua_str(&t);
    doc(
        w,
        e.doc.as_deref(),
        &format!(
            "One of the {} variants: {{ kind = ..., value = ... }}.",
            e.name
        ),
    );
    if e.deprecated {
        w.line("-- @deprecated");
    }
    open_type(w, &t, true);

    for v in &e.variants {
        let k = lua_variant_kind(&v.name);
        if has_payload(v) {
            w.line(&format!("--- The {k} variant, holding value."));
            w.line(&format!("function M.{t}.{k}(value) return setmetatable({{ kind = {}, value = value }}, M.{t}) end", lua_str(&k)));
        } else {
            w.line(&format!("--- The {k} variant."));
            w.line(&format!(
                "function M.{t}.{k}() return setmetatable({{ kind = {} }}, M.{t}) end",
                lua_str(&k)
            ));
        }
    }
    w.blank();

    // validate
    w.line("--- Checks the variant's kind and value; raises an error if they don't fit.");
    w.line(&format!("function M.{t}.validate(v)"));
    w.indent();
    w.line(&format!("R.want_table(v, {at})"));
    for (i, v) in e.variants.iter().enumerate() {
        let k = lua_variant_kind(&v.name);
        w.line(&format!(
            "{} v.kind == {} then",
            if i == 0 { "if" } else { "elseif" },
            lua_str(&k)
        ));
        if has_payload(v) {
            w.line(&format!(
                "  {}",
                want(&v.ty, "v.value", &format!("{t}.{k}"))
            ));
        }
    }
    w.line("else");
    w.line(&format!(
        "  R.fail({at}, \"unknown kind \" .. tostring(v.kind))"
    ));
    w.line("end");
    w.dedent();
    w.line("end");
    w.blank();

    // to_raw
    w.line(&format!(
        "--- A {t} as an item: the variant's literal or value."
    ));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    w.line("local raw");
    for (i, v) in e.variants.iter().enumerate() {
        let k = lua_variant_kind(&v.name);
        let raw = if let Some(n) = int_literal(v) {
            if n < 0 {
                format!("R.int({})", lua_int(n))
            } else {
                format!("R.uint({})", lua_int(n))
            }
        } else if has_payload(v) {
            to_raw(&v.ty, "v.value")
        } else if is_nil(v) {
            // `null` is CBOR / JSON null, not text (dgtlrift/cddlc#147).
            "R.null()".to_owned()
        } else {
            // A text literal is written as its text.
            format!("R.text({})", lua_str(&cddlc_codegen::enum_variant_text(v)))
        };
        w.line(&format!(
            "{} v.kind == {} then raw = {raw}",
            if i == 0 { "if" } else { "elseif" },
            lua_str(&k)
        ));
    }
    if !e.variants.is_empty() {
        w.line("end");
    }
    match e.tagged {
        Some(tag) => w.line(&format!("return R.tag({}, raw)", lua_int(tag.0 as i128))),
        None => w.line("return raw"),
    }
    w.dedent();
    w.line("end");
    w.blank();

    // from_raw: literals first, then the variant whose kind the item has.
    w.line(&format!(
        "--- Reads a {t} from an item: literals first, then by the item's kind."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    match e.tagged {
        Some(tag) => w.line(&format!(
            "local item = R.untag(raw, {}, {at})",
            lua_int(tag.0 as i128)
        )),
        None => w.line("local item = raw"),
    }
    let payload = |f: &dyn Fn(&Primitive) -> bool| {
        e.variants
            .iter()
            .find(|v| has_payload(v) && matches!(&v.ty, TypeRef::Primitive(p) if f(p)))
    };
    let ctor = |v: &EnumVariant, arg: Option<&str>| {
        format!("M.{t}.{}({})", lua_variant_kind(&v.name), arg.unwrap_or(""))
    };
    let text_lits: Vec<&EnumVariant> = e
        .variants
        .iter()
        .filter(|v| !has_payload(v) && int_literal(v).is_none() && !is_nil(v))
        .collect();
    if let Some(v) = e.variants.iter().find(|v| is_nil(v)) {
        w.line(&format!(
            "if item.k == \"null\" then return {} end",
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
    // JSON writes bytes as base64url text: read them as text, unless a tstr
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
            .filter(|v| has_payload(v))
        {
            let TypeRef::Named(n) = &v.ty else { continue };
            w.line("do");
            w.line(&format!(
                "  local ok, x = pcall(M.{}.from_raw, item)",
                lua_type_name(n)
            ));
            w.line(&format!("  if ok then return {} end", ctor(v, Some("x"))));
            w.line("end");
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
        w.line("if item.k == \"text\" then");
        w.indent();
        probe_before(w, &takes_text);
        for v in &text_lits {
            w.line(&format!(
                "if item.v == {} then return {} end",
                lua_str(&cddlc_codegen::enum_variant_text(v)),
                ctor(v, None)
            ));
        }
        if let Some(v) = tstr {
            w.line(&format!("return {}", ctor(v, Some("item.v"))));
        } else if let Some(v) = json_bytes {
            w.line(&format!("local ok, b = pcall(R.as_bytes, item, {at})"));
            w.line(&format!("if ok then return {} end", ctor(v, Some("b"))));
        }
        w.dedent();
        w.line("end");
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
        w.line("if item.k == \"uint\" then");
        w.indent();
        probe_before(w, &takes_uint);
        for (v, n) in &pos_lits {
            w.line(&format!(
                "if item.v == {} then return {} end",
                lua_int(*n),
                ctor(v, None)
            ));
        }
        // A `nint` alternative takes no unsigned integer (dgtlrift/cddlc#136).
        if let Some(v) = uint {
            w.line(&format!("return {}", ctor(v, Some("item.v"))));
        } else if let Some(v) = int.filter(|v| !negative_only(&v.constraints)) {
            w.line(&format!(
                "if item.v >= 0 then return {} end",
                ctor(v, Some("item.v"))
            ));
        } else if let Some(v) = float {
            w.line(&format!(
                "return {}",
                ctor(v, Some(&format!("R.as_float(item, {at})")))
            ));
        }
        w.dedent();
        w.line("end");
    }
    if !neg_lits.is_empty() || int.is_some() || float.is_some() {
        w.line("if item.k == \"nint\" then");
        w.indent();
        probe_before(w, &takes_nint);
        for (v, n) in &neg_lits {
            w.line(&format!(
                "if item.v == {} then return {} end",
                lua_int(*n),
                ctor(v, None)
            ));
        }
        if let Some(v) = int {
            w.line(&format!("return {}", ctor(v, Some("item.v"))));
        } else if let Some(v) = float {
            w.line(&format!("return {}", ctor(v, Some("R.tofloat(item.v)"))));
        }
        w.dedent();
        w.line("end");
    }
    if let Some(v) = float {
        w.line(&format!(
            "if item.k == \"float\" then return {} end",
            ctor(v, Some("item.v"))
        ));
    }
    if let Some(v) = boolean {
        w.line(&format!(
            "if item.k == \"bool\" then return {} end",
            ctor(v, Some("item.v"))
        ));
    }
    if let Some(v) = bytes {
        w.line(&format!(
            "if item.k == \"bytes\" then return {} end",
            ctor(v, Some("item.v"))
        ));
    }
    for v in e
        .variants
        .iter()
        .filter(|v| has_payload(v) && matches!(&v.ty, TypeRef::Named(_)))
    {
        let TypeRef::Named(n) = &v.ty else { continue };
        w.line("do");
        w.line(&format!(
            "  local ok, x = pcall(M.{}.from_raw, item)",
            lua_type_name(n)
        ));
        w.line(&format!("  if ok then return {} end", ctor(v, Some("x"))));
        w.line("end");
    }
    match any_item {
        Some(v) => w.line(&format!("return {}", ctor(v, Some("item")))),
        None => w.line(&format!(
            "R.fail({at}, \"no variant matches \" .. R.kind_name(item), raw, \"one of the alternatives\")"
        )),
    }
    w.dedent();
    w.line("end");
    emit_encode_decode(w, cx, &t);
}

// ── Array ─────────────────────────────────────────────────────────────────────

fn emit_array(w: &mut IndentWriter, cx: &Cx, a: &ArrayDef) {
    let t = lua_type_name(&a.name);
    doc(
        w,
        a.doc.as_deref(),
        &format!("The {} array: a sequence of its items.", a.name),
    );
    if a.deprecated {
        w.line("-- @deprecated");
    }
    open_type(w, &t, true);
    w.line(&format!("--- Makes a {t} from a sequence of items."));
    w.line(&format!(
        "function M.{t}.new(items) return setmetatable(items or {{}}, M.{t}) end"
    ));
    w.blank();
    w.line("--- Checks every item's type; raises an error if one doesn't fit.");
    w.line(&format!("function M.{t}.validate(v)"));
    w.line(&format!("  R.want_table(v, {})", lua_str(&t)));
    w.line(&format!(
        "  for _, x in ipairs(v) do {} end",
        want(&a.element, "x", &format!("{t} item"))
    ));
    w.line("end");
    w.blank();
    w.line(&format!("--- A {t} as an array item."));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    w.line("local items = {}");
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
            "for _, x in ipairs(v) do for _, m in ipairs(R.as_array({}, {})) do items[#items + 1] = m end end",
            to_raw(&a.element, "x"), lua_str(&t)
        ));
    } else {
        w.line(&format!(
            "for i, x in ipairs(v) do items[i] = {} end",
            to_raw(&a.element, "x")
        ));
    }
    match a.tagged {
        Some(tag) => w.line(&format!(
            "return R.tag({}, R.array(items))",
            lua_int(tag.0 as i128)
        )),
        None => w.line("return R.array(items)"),
    }
    w.dedent();
    w.line("end");
    w.blank();
    w.line(&format!(
        "--- Reads a {t} from an array item, checking each item's kind."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    let raw = match a.tagged {
        Some(tag) => format!("R.untag(raw, {}, {})", lua_int(tag.0 as i128), lua_str(&t)),
        None => "raw".into(),
    };
    w.line(&format!("local v = setmetatable({{}}, M.{t})"));
    if let Some(n) = flat {
        w.line(&format!("local all = R.as_array({raw}, {})", lua_str(&t)));
        w.line(&format!(
            "if #all % {n} ~= 0 then R.fail({}, \"a partial group\", R.whole[all]) end",
            lua_str(&t)
        ));
        w.line(&format!("for i = 1, #all, {n} do"));
        w.line("  local g = {}");
        w.line(&format!("  for j = 1, {n} do g[j] = all[i + j - 1] end"));
        w.line(&format!(
            "  v[#v + 1] = {}",
            from_raw(&a.element, "R.array(g)", &format!("{t} item"))
        ));
        w.line("end");
    } else {
        w.line(&format!(
            "for i, x in ipairs(R.as_array({raw}, {})) do v[i] = {} end",
            lua_str(&t),
            from_raw(&a.element, "x", &format!("{t} item"))
        ));
    }
    if let Some(check) = lua_count_check(&a.occurrence, "#v", &t, "items", "raw") {
        w.line(&check);
    }
    w.line("return v");
    w.dedent();
    w.line("end");
    emit_encode_decode(w, cx, &t);
}

// ── Table ─────────────────────────────────────────────────────────────────────

/// A table key that's a choice of plain integers and text (RFC 9597's
/// `Claim-Label = int / text`): whether it takes an integer, and text. Such
/// a table is keyed by the plain value, which Lua compares by value, not by
/// a choice table, which it compares by identity.
fn scalar_choice_key(ty: &TypeRef, module: &IrModule) -> Option<(bool, bool)> {
    let TypeRef::Named(n) = ty else { return None };
    let Some(TypeDef::Enum(e)) = module.get(n) else {
        return None;
    };
    let (mut int, mut text) = (false, false);
    for v in &e.variants {
        match &v.ty {
            _ if !v.constraints.is_empty() => return None,
            TypeRef::Primitive(Primitive::Uint | Primitive::Int) => int = true,
            TypeRef::Primitive(Primitive::Tstr) => text = true,
            _ => return None,
        }
    }
    (int || text).then_some((int, text))
}

/// A table (`{ * tstr => uint }`): a Lua table from key to value, written in
/// key order (dgtlrift/cddlc#82). Its keys are text, as the runtime's map
/// items have text keys.
fn emit_table(w: &mut IndentWriter, cx: &Cx, m: &MapDef) {
    let t = lua_type_name(&m.name);
    doc(
        w,
        m.doc.as_deref(),
        &format!("The {} table: a Lua table from key to value.", m.name),
    );
    if m.deprecated {
        w.line("-- @deprecated");
    }
    open_type(w, &t, true);
    w.line(&format!("--- Makes a {t} from a table of entries."));
    w.line(&format!(
        "function M.{t}.new(entries) return setmetatable(entries or {{}}, M.{t}) end"
    ));
    w.blank();
    w.line("--- Checks every entry's types; raises an error if one doesn't fit.");
    w.line(&format!("function M.{t}.validate(v)"));
    w.line(&format!("  R.want_table(v, {})", lua_str(&t)));
    let scalar = scalar_choice_key(&m.key_ty, cx.module);
    let want_key = match scalar {
        Some((int, text)) => {
            let mut ok = Vec::new();
            if int {
                ok.push("math.type(k) == \"integer\"");
            }
            if text {
                ok.push("type(k) == \"string\"");
            }
            format!(
                "if not ({}) then R.fail({}, \"expected {}\") end",
                ok.join(" or "),
                lua_str(&format!("{t} key")),
                match (int, text) {
                    (true, true) => "an integer or text",
                    (true, false) => "an integer",
                    _ => "text",
                }
            )
        }
        None => want(&m.key_ty, "k", &format!("{t} key")),
    };
    w.line(&format!(
        "  for k, x in pairs(v) do {want_key}; {} end",
        want(&m.val_ty, "x", &format!("{t} value"))
    ));
    w.line("end");
    w.blank();
    w.line(&format!(
        "--- A {t} as a map item, its entries in key order."
    ));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    w.line("local keys = {}");
    w.line("for k in pairs(v) do keys[#keys + 1] = k end");
    // Integer keys before text ones, as CBOR's key order has them; Lua
    // can't compare the two.
    w.line(match scalar {
        Some((true, true)) => "table.sort(keys, function(a, b) if type(a) ~= type(b) then return type(a) == \"number\" end return a < b end)",
        _ => "table.sort(keys)",
    });
    w.line("local entries = {}");
    // A key is text or an item: an integer key is an integer item, or its
    // decimal text in JSON (RFC 8727).
    let int_key =
        cddlc_codegen::key_is_integer(&m.key_ty, cx.module) || matches!(scalar, Some((true, _)));
    // A uint key above 2^63 is held as its 64-bit pattern (dgtlrift/cddlc#500).
    let uint_key = key_is_uint(&m.key_ty, cx.module);
    let key = match (int_key, scalar) {
        (true, _) if uint_key && cx.json() => "R.uint_text(k)".to_string(),
        (true, _) if uint_key => "R.uint(k)".to_string(),
        (true, Some((_, true))) if cx.json() => {
            "(math.type(k) == \"integer\" and string.format(\"%d\", k) or k)".to_string()
        }
        (true, Some((_, true))) => "(math.type(k) == \"integer\" and R.int(k) or k)".to_string(),
        (true, _) if cx.json() => "string.format(\"%d\", k)".to_string(),
        (true, _) => "R.int(k)".to_string(),
        (false, _) => "k".to_string(),
    };
    w.line(&format!(
        "for i, k in ipairs(keys) do entries[i] = {{ {key}, {} }} end",
        to_raw(&m.val_ty, "v[k]")
    ));
    match m.tagged {
        Some(tag) => w.line(&format!(
            "return R.tag({}, R.map(entries))",
            lua_int(tag.0 as i128)
        )),
        None => w.line("return R.map(entries)"),
    }
    w.dedent();
    w.line("end");
    w.blank();
    w.line(&format!(
        "--- Reads a {t} from a map item, checking each entry's kinds."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    let raw = match m.tagged {
        Some(tag) => format!("R.untag(raw, {}, {})", lua_int(tag.0 as i128), lua_str(&t)),
        None => "raw".into(),
    };
    w.line(&format!("local v = setmetatable({{}}, M.{t})"));
    w.line(&format!(
        "for k, x in pairs(R.as_map({raw}, {})) do v[{}] = {} end",
        lua_str(&t),
        if int_key { "R.int_key(k)" } else { "k" },
        from_raw(&m.val_ty, "x", &format!("{t} value"))
    ));
    if let Some(check) = lua_count_check(&m.occurrence, "R.size(v)", &t, "entries", "raw") {
        w.line(&check);
    }
    // Its keys checked too, so a choice of one-entry maps takes the right
    // one (RFC 8727).
    w.line(&format!("M.{t}.validate(v)"));
    w.line("return v");
    w.dedent();
    w.line("end");
    emit_encode_decode(w, cx, &t);
}

/// A call failing unless `n` items or entries of an array or a map are
/// within `occ`'s bounds (`{ + tstr => tstr }`, dgtlrift/cddlc#505).
fn lua_count_check(occ: &Occurrence, n: &str, t: &str, of: &str, item: &str) -> Option<String> {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    if min == 0 && max.is_none() {
        return None;
    }
    let max = max.map_or("nil".to_string(), |m| m.to_string());
    Some(format!(
        "R.count({item}, {n}, {min}, {max}, {}, {})",
        lua_str(t),
        lua_str(of)
    ))
}

/// Whether a map's keys are all `uint`, through aliases and tags.
fn key_is_uint(ty: &TypeRef, module: &IrModule) -> bool {
    fn go(ty: &TypeRef, module: &IrModule, depth: usize) -> bool {
        match ty {
            TypeRef::Primitive(p) => matches!(p, Primitive::Uint),
            TypeRef::Named(n) if depth < 32 => match module.get(n) {
                Some(TypeDef::Alias(a)) => go(&a.ty, module, depth + 1),
                _ => false,
            },
            TypeRef::Tagged(_, inner) => go(inner, module, depth),
            TypeRef::Choice(cs) => !cs.is_empty() && cs.iter().all(|c| go(c, module, depth)),
            _ => false,
        }
    }
    go(ty, module, 0)
}

// ── Alias ─────────────────────────────────────────────────────────────────────

fn emit_alias(w: &mut IndentWriter, cx: &Cx, a: &AliasDef) {
    let t = lua_type_name(&a.name);
    doc(
        w,
        a.doc.as_deref(),
        &format!("A {} value (a plain Lua value).", a.name),
    );
    if a.deprecated {
        w.line("-- @deprecated");
    }
    open_type(w, &t, false);
    w.line("--- Checks the value's type and CDDL constraints; raises an error if one fails.");
    w.line(&format!("function M.{t}.validate(v)"));
    w.indent();
    w.line(&format!(
        "if v == nil then R.fail({}, \"missing\") end",
        lua_str(&t)
    ));
    w.line(&want(&a.ty, "v", &t));
    emit_checks(w, &a.ty, &a.constraints, "v", &t);
    w.dedent();
    w.line("end");
    w.blank();
    w.line(&format!("--- A {t} as an item."));
    w.line(&format!("function M.{t}.to_raw(v)"));
    w.indent();
    w.line(&format!("M.{t}.validate(v)"));
    let raw = to_raw(&a.ty, "v");
    match a.tagged {
        Some(tag) => w.line(&format!("return R.tag({}, {raw})", lua_int(tag.0 as i128))),
        None => w.line(&format!("return {raw}")),
    }
    w.dedent();
    w.line("end");
    w.blank();
    w.line(&format!(
        "--- Reads a {t} from an item, checking its kind and constraints."
    ));
    w.line(&format!("function M.{t}.from_raw(raw)"));
    w.indent();
    let raw = match a.tagged {
        Some(tag) => format!("R.untag(raw, {}, {})", lua_int(tag.0 as i128), lua_str(&t)),
        None => "raw".into(),
    };
    w.line(&format!("local v = {}", from_raw(&a.ty, &raw, &t)));
    for c in checks_decoded(&a.ty, &a.constraints, "v", &t) {
        w.line(&c);
    }
    w.line(&format!("M.{t}.validate(v)"));
    w.line("return v");
    w.dedent();
    w.line("end");
    emit_encode_decode(w, cx, &t);
}

// ── Specs ─────────────────────────────────────────────────────────────────────

fn emit_spec(cx: &Cx) -> String {
    let mut w = IndentWriter::new(2);
    header(&mut w, cx);
    w.line("-- Roundtrip specs: run `busted` in this directory.");
    w.blank();
    w.line(&format!("local M = require({})", lua_str(cx.modname)));
    w.blank();
    for (_, def) in &cx.module.types {
        let tests: Vec<(String, Vec<String>)> = match def {
            TypeDef::Struct(s) => struct_specs(cx, s),
            TypeDef::Enum(e) => enum_specs(cx, e),
            TypeDef::Alias(a) => alias_specs(cx, a),
            TypeDef::Array(a) => array_specs(cx, a),
            TypeDef::Map(m) => table_specs(cx, m),
        };
        if tests.is_empty() {
            continue;
        }
        w.line(&format!(
            "describe({}, function()",
            lua_str(&lua_type_name(def.name()))
        ));
        w.indent();
        for (i, (name, body)) in tests.iter().enumerate() {
            if i > 0 {
                w.blank();
            }
            w.line(&format!("it({}, function()", lua_str(name)));
            w.indent();
            for l in body {
                w.line(l);
            }
            w.dedent();
            w.line("end)");
        }
        w.dedent();
        w.line("end)");
        w.blank();
    }
    format!("{}\n", w.finish().trim_end())
}

fn roundtrip(t: &str, value: &str) -> Vec<String> {
    vec![
        format!("local original = {value}"),
        format!("assert.same(original, M.{t}.decode(M.{t}.encode(original)))"),
    ]
}

fn struct_specs(cx: &Cx, s: &StructDef) -> Vec<(String, Vec<String>)> {
    let t = lua_type_name(&s.name);
    let mut out = vec![
        (
            "roundtrips default values".into(),
            roundtrip(&t, &lua_struct_value(cx, s, false, 0)),
        ),
        (
            "roundtrips explicit values".into(),
            roundtrip(&t, &lua_struct_value(cx, s, true, 0)),
        ),
    ];
    // Decoding keeps the order the other entries came in (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() && !cx.json() {
        out.push((
            "keeps its other entries' wire order".into(),
            vec![
                format!("local original = {}", lua_struct_value(cx, s, true, 0)),
                format!("local decoded = M.{t}.decode(M.{t}.encode(original))"),
                format!("assert.same(M.{t}.others(original), M.{t}.others(decoded))"),
                format!("assert.equal(#M.{t}.others(decoded), #M.{t}.other_order(decoded))"),
            ],
        ));
    }
    if s.tagged.is_some() && !cx.json() {
        out.push((
            "encodes its CBOR tag".into(),
            vec![
                format!(
                    "local data = M.{t}.encode({})",
                    lua_struct_value(cx, s, false, 0)
                ),
                "assert.equal(6, data:byte(1) >> 5) -- CBOR major type 6: tag".into(),
            ],
        ));
    }
    out
}

fn enum_specs(cx: &Cx, e: &EnumDef) -> Vec<(String, Vec<String>)> {
    let t = lua_type_name(&e.name);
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
        let mut body = roundtrip(&t, &lua_variant_value(cx, e, v, 0));
        // A map variant with the same members as an earlier one decodes as
        // that one, to the same encoding (dgtlrift/cddlc#192).
        if cddlc_codegen::decodes_as_earlier(e, v, cx.module) {
            if let Some(last) = body.last_mut() {
                *last = if cddlc_codegen::is_map_valued(&v.ty, cx.module) {
                    // A map the earlier alternative writes in its own member
                    // order: the decoded value keeps its encoding
                    // (dgtlrift/cddlc#443).
                    format!("local once = M.{t}.decode(M.{t}.encode(original)); assert.equal(M.{t}.encode(once), M.{t}.encode(M.{t}.decode(M.{t}.encode(once))))")
                } else {
                    format!("assert.equal(M.{t}.encode(original), M.{t}.encode(M.{t}.decode(M.{t}.encode(original))))")
                };
            }
        }
        body.push(format!(
            "assert.equal({}, original.kind)",
            lua_str(&lua_variant_kind(&v.name))
        ));
        out.push((
            format!("roundtrips the {} variant", lua_variant_kind(&v.name)),
            body,
        ));
    }
    let lits: Vec<i128> = e.variants.iter().filter_map(int_literal).collect();
    let takes_number = e.variants.iter().any(|v| {
        has_payload(v)
            && matches!(&v.ty,
        TypeRef::Primitive(p) if matches!(p, Primitive::Uint | Primitive::Int) || is_float(p))
    });
    if !lits.is_empty() && !takes_number && e.tagged.is_none() {
        if let Some(other) = (0i128..24).find(|k| !lits.contains(k)) {
            // A CBOR unsigned integer below 24 is the one byte itself.
            let data = if cx.json() {
                lua_str(&other.to_string())
            } else {
                format!("string.char({other})")
            };
            out.push((
                "rejects an integer no variant names".into(),
                vec![format!(
                    "assert.has_error(function() M.{t}.decode({data}) end)"
                )],
            ));
        }
    }
    out
}

fn alias_specs(cx: &Cx, a: &AliasDef) -> Vec<(String, Vec<String>)> {
    let t = lua_type_name(&a.name);
    let mut out = vec![(
        "roundtrips a valid value".into(),
        roundtrip(
            &t,
            &lua_value(cx, &a.ty, &Occurrence::Required, &a.constraints, false, 1),
        ),
    )];
    if let Some(bad) = lua_invalid_value(&a.constraints, &a.ty) {
        out.push((
            "rejects a value outside its constraints".into(),
            vec![format!(
                "assert.has_error(function() M.{t}.encode({bad}) end)"
            )],
        ));
    }
    out
}

fn array_specs(cx: &Cx, a: &ArrayDef) -> Vec<(String, Vec<String>)> {
    let t = lua_type_name(&a.name);
    let item = lua_value(cx, &a.element, &Occurrence::Required, &[], true, 1);
    let items = vec![item; cddlc_codegen::fill_count(&a.occurrence, 2) as usize];
    let mut out = Vec::new();
    // Not when it needs items (`[+ int]`; dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&a.occurrence) {
        out.push((
            "roundtrips an empty array".into(),
            roundtrip(&t, &format!("M.{t}.new({{}})")),
        ));
    }
    out.push((
        "roundtrips items".into(),
        roundtrip(&t, &format!("M.{t}.new({{ {} }})", items.join(", "))),
    ));
    out
}

fn table_specs(cx: &Cx, m: &MapDef) -> Vec<(String, Vec<String>)> {
    let t = lua_type_name(&m.name);
    let mut out = Vec::new();
    // Not when it needs entries (`{ + tstr => tstr }`; dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&m.occurrence) {
        out.push((
            "roundtrips an empty table".into(),
            roundtrip(&t, &format!("M.{t}.new({{}})")),
        ));
    }
    out.push((
        "roundtrips entries".into(),
        roundtrip(&t, &lua_table_value(cx, m, true, 1)),
    ));
    out
}

/// A table with one entry.
fn lua_table_value(cx: &Cx, m: &MapDef, explicit: bool, depth: usize) -> String {
    // Empty where its entry would stop the nesting (dgtlrift/cddlc#245), if
    // it may be (dgtlrift/cddlc#505).
    if depth >= MAX_FIXTURE_DEPTH
        && (cddlc_codegen::may_be_empty(&m.occurrence)
            || cddlc_codegen::reaches_itself(&m.name, cx.module))
    {
        return format!("M.{}.new({{}})", lua_type_name(&m.name));
    }
    let key = match scalar_choice_key(&m.key_ty, cx.module) {
        // Keyed by the plain value (`scalar_choice_key`).
        Some((true, _)) => "1".to_owned(),
        Some(_) => "\"a\"".to_owned(),
        None => lua_value(
            cx,
            &m.key_ty,
            &Occurrence::Required,
            &[],
            explicit,
            depth + 1,
        ),
    };
    let val = lua_value(
        cx,
        &m.val_ty,
        &Occurrence::Required,
        &[],
        explicit,
        depth + 1,
    );
    format!("M.{}.new({{ [{key}] = {val} }})", lua_type_name(&m.name))
}

// ── Test values ───────────────────────────────────────────────────────────────

/// Nesting depth past which a named type's test value is not built further.
const MAX_FIXTURE_DEPTH: usize = 4;

fn lua_struct_value(cx: &Cx, s: &StructDef, explicit: bool, depth: usize) -> String {
    let mut members: Vec<String> = s
        .fields
        .iter()
        .filter_map(|f| {
            let v = lua_value(
                cx,
                &f.ty,
                &f.occurrence,
                &f.constraints,
                explicit,
                depth + 1,
            );
            (v != "nil").then(|| format!("{} = {v}", lua_member_name(&f.name)))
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
                            lua_str(&cddlc_codegen::rest_text_key(s, n, j))
                        }
                        _ if rest_text(cx, r) => lua_str(&format!("other-key-{n}-{j}")),
                        TypeRef::Primitive(Primitive::Uint) => base.to_string(),
                        TypeRef::Primitive(Primitive::Int) => format!("-{base}"),
                        TypeRef::Choice(cs) if choice_takes_text(cs) => {
                            lua_str(&format!("other-key-{n}-{j}"))
                        }
                        _ if n == 0 && j == 0 => lua_value(
                            cx,
                            &r.key_ty,
                            &Occurrence::Required,
                            &[],
                            explicit,
                            depth + 1,
                        ),
                        _ => return None,
                    };
                    let v = lua_value(
                        cx,
                        &r.val_ty,
                        &Occurrence::Required,
                        &[],
                        explicit,
                        depth + 1,
                    );
                    Some(format!("{{ {k}, {v} }}"))
                })
                .collect();
            if !entries.is_empty() {
                members.push(format!(
                    "{} = {{ {} }}",
                    lua_member_name(&r.name),
                    entries.join(", ")
                ));
            }
        }
    } else if let Some(r) = &s.rest {
        if explicit || matches!(r.occurrence, Occurrence::OneOrMore { .. }) {
            let v = lua_value(
                cx,
                &r.val_ty,
                &Occurrence::Required,
                &[],
                explicit,
                depth + 1,
            );
            if rest_text(cx, r) {
                members.push(format!(
                    "{} = {{ [\"other-key\"] = {v} }}",
                    lua_member_name(&r.name)
                ));
            } else {
                // A { key, value } pair, the key of its own type (dgtlrift/cddlc#181).
                let k = match &r.key_ty {
                    TypeRef::Choice(cs) if choice_takes_text(cs) => lua_str("other-key"),
                    _ => lua_value(
                        cx,
                        &r.key_ty,
                        &Occurrence::Required,
                        &[],
                        explicit,
                        depth + 1,
                    ),
                };
                members.push(format!(
                    "{} = {{ {{ {k}, {v} }} }}",
                    lua_member_name(&r.name)
                ));
            }
        }
    }
    if members.is_empty() {
        format!("M.{}.new({{}})", lua_type_name(&s.name))
    } else {
        format!(
            "M.{}.new({{ {} }})",
            lua_type_name(&s.name),
            members.join(", ")
        )
    }
}

fn lua_variant_value(cx: &Cx, e: &EnumDef, v: &EnumVariant, depth: usize) -> String {
    let t = lua_type_name(&e.name);
    let k = lua_variant_kind(&v.name);
    if !has_payload(v) {
        return format!("M.{t}.{k}()");
    }
    format!(
        "M.{t}.{k}({})",
        lua_value(cx, &v.ty, &Occurrence::Required, &[], true, depth + 1)
    )
}

/// A valid test value: the literal a type is pinned to, a value inside its
/// constraints, or a default/explicit value.
/// Whether an array or a table may be empty (`*`, not `+`).
fn container_may_be_empty(d: &TypeDef) -> bool {
    match d {
        TypeDef::Array(a) => cddlc_codegen::may_be_empty(&a.occurrence),
        TypeDef::Map(m) => cddlc_codegen::may_be_empty(&m.occurrence),
        _ => true,
    }
}

fn lua_value(
    cx: &Cx,
    ty: &TypeRef,
    occ: &Occurrence,
    constraints: &[Constraint],
    explicit: bool,
    depth: usize,
) -> String {
    match occ {
        Occurrence::Optional if !explicit => return "nil".into(),
        // As many items as the member needs (`+`: one, `2*3`: two).
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            let min = cddlc_codegen::repeat_bounds(occ).0;
            if min == 0 {
                return "{}".into();
            }
            let item = lua_value(cx, ty, &Occurrence::Required, constraints, explicit, depth);
            let items: Vec<String> = (0..min).map(|_| item.clone()).collect();
            return format!("{{ {} }}", items.join(", "));
        }
        _ => {}
    }
    if let Some(p) = base_primitive(ty) {
        if let Some(l) = constraints.iter().find_map(|c| match c {
            Constraint::Eq(v) if literal_fits(v, p) => lua_literal(v).map(|l| {
                if is_float(p) && !l.contains('.') {
                    format!("{l}.0")
                } else {
                    l
                }
            }),
            _ => None,
        }) {
            return l;
        }
        // Text its `.regexp` takes (dgtlrift/cddlc#351).
        if matches!(p, Primitive::Tstr) {
            if let Some(t) = cddlc_codegen::regexp_text_sample(constraints) {
                return lua_str(&t);
            }
        }
        for c in constraints {
            match (c, p) {
                // `.bits`: every allowed bit set (dgtlrift/cddlc#107).
                (Constraint::Bits(b), Primitive::Uint) => {
                    return lua_int(cddlc_codegen::bits_mask_u64(b) as i128)
                }
                (Constraint::Bits(b), Primitive::Bstr) => {
                    return lua_bytes(&cddlc_codegen::bits_mask_bytes(b))
                }
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Tstr,
                ) => return format!("string.rep(\"a\", {n})"),
                (
                    Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. },
                    Primitive::Bstr,
                ) => return format!("string.rep(\"\\0\", {n})"),
                (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Int) => {
                    return lua_int(*lo as i128)
                }
                // A `uint` with an int range (RFC 9171's `block-number:
                // (uint .gt 1)`, dgtlrift/cddlc#440).
                (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Uint) => {
                    return lua_int((*lo).max(0) as i128)
                }
                (Constraint::ValueRangeUint { min: Some(lo), .. }, Primitive::Uint) => {
                    return lua_int(*lo as i128)
                }
                // A float inside its bounds (dgtlrift/cddlc#360).
                (Constraint::ValueRangeF64 { .. }, _) if is_float(p) => {
                    let v =
                        cddlc_ir::float_range_sample(constraints, if explicit { 1.5 } else { 0.0 });
                    if let Some(v) = v {
                        return lua_float(v);
                    }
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
                    return lua_int(if *inclusive {
                        *hi as i128
                    } else {
                        *hi as i128 - 1
                    });
                }
                _ => {}
            }
        }
    }
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Uint => (if explicit { "42" } else { "0" }).into(),
            Primitive::Int => (if explicit { "-1" } else { "0" }).into(),
            Primitive::Bool => explicit.to_string(),
            // 1.5 is exact as a float32, so it reads back unchanged from any decoder.
            Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float => {
                (if explicit { "1.5" } else { "0.0" }).into()
            }
            Primitive::Tstr => (if explicit { "\"hello\"" } else { "\"\"" }).into(),
            Primitive::Bstr => (if explicit { "\"\\1\\2\"" } else { "\"\"" }).into(),
            // An item that isn't a byte string, `[1, "a"]` (dgtlrift/cddlc#178), or `null`.
            Primitive::Any => (if explicit {
                "{ k = \"array\", v = { { k = \"uint\", v = 1 }, { k = \"text\", v = \"a\" } } }"
            } else {
                "{ k = \"null\" }"
            })
            .into(),
            Primitive::Null | Primitive::Undefined => "M.null".into(),
        },
        TypeRef::Tagged(_, inner) => lua_value(
            cx,
            inner,
            &Occurrence::Required,
            constraints,
            explicit,
            depth,
        ),
        // A choice's first alternative (null isn't a value of it).
        TypeRef::Choice(cs) => match cs.first() {
            Some(first) => lua_value(cx, first, &Occurrence::Required, &[], explicit, depth),
            None => "M.null".into(),
        },
        TypeRef::Named(n) => {
            let t = lua_type_name(n);
            match cx.module.get(n) {
                // Where the nesting stops, an array or table is empty, not
                // nil: a required one must be there (dgtlrift/cddlc#245).
                // One that can't be empty is built in full, or left out (an
                // optional member's) if it holds itself (dgtlrift/cddlc#505).
                Some(d @ (TypeDef::Array(_) | TypeDef::Map(_)))
                    if depth > MAX_FIXTURE_DEPTH && container_may_be_empty(d) =>
                {
                    format!("M.{t}.new({{}})")
                }
                Some(TypeDef::Array(_) | TypeDef::Map(_))
                    if depth > MAX_FIXTURE_DEPTH
                        && cddlc_codegen::reaches_itself(n, cx.module) =>
                {
                    "nil".into()
                }
                // An enum takes a variant that doesn't nest, if it has one
                // (`link = next / null`; dgtlrift/cddlc#224).
                // Not `null` if another doesn't nest: an optional member's
                // `null` reads back as absent (dgtlrift/cddlc#505).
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
                    .map(|v| lua_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| "nil".into()),
                // An alias doesn't nest by itself, and a struct goes a few
                // levels further, so a required one is there: its members
                // stop the nesting (RFC 8727's `PostalAddress`).
                // One that doesn't hold itself is built in full (dgtlrift/cddlc#445).
                Some(TypeDef::Struct(_))
                    if depth > MAX_FIXTURE_DEPTH + 3 && cddlc_codegen::reaches_itself(n, cx.module) =>
                {
                    "nil".into()
                }
                Some(TypeDef::Struct(s)) => lua_struct_value(cx, s, explicit, depth),
                Some(TypeDef::Alias(a)) => lua_value(
                    cx,
                    &a.ty,
                    &Occurrence::Required,
                    &a.constraints,
                    explicit,
                    depth + 1,
                ),
                // Not an array or a table that needs items (dgtlrift/cddlc#505).
                Some(d)
                    if depth > MAX_FIXTURE_DEPTH
                        && !matches!(d, TypeDef::Array(_) | TypeDef::Map(_)) =>
                {
                    "nil".into()
                }
                Some(TypeDef::Enum(e)) => e
                    .variants
                    .first()
                    .map(|v| lua_variant_value(cx, e, v, depth))
                    .unwrap_or_else(|| "nil".into()),
                // The items it needs (`[+ int]`; dgtlrift/cddlc#505).
                Some(TypeDef::Array(a)) => {
                    let item =
                        lua_value(cx, &a.element, &Occurrence::Required, &[], explicit, depth + 1);
                    let count = cddlc_codegen::fill_count(&a.occurrence, 0) as usize;
                    // No item where the nesting stops: left out, as an
                    // optional member is.
                    if item == "nil" && count > 0 {
                        return "nil".into();
                    }
                    format!("M.{t}.new({{ {} }})", vec![item; count].join(", "))
                }
                Some(TypeDef::Map(m)) => lua_table_value(cx, m, explicit, depth),
                None => "nil".into(),
            }
        }
    }
}

/// A value just outside an alias's constraints, if there is a simple one.
fn lua_invalid_value(constraints: &[Constraint], ty: &TypeRef) -> Option<String> {
    let p = base_primitive(ty)?;
    for c in constraints {
        match (c, p) {
            (Constraint::SizeExact(n), Primitive::Tstr) => {
                return Some(format!("string.rep(\"a\", {})", n + 1))
            }
            (Constraint::SizeExact(n), Primitive::Bstr) => {
                return Some(format!("string.rep(\"\\0\", {})", n + 1))
            }
            (Constraint::ValueRangeInt { min: Some(lo), .. }, Primitive::Int) if *lo > i64::MIN => {
                return Some(lua_int(*lo as i128 - 1))
            }
            (Constraint::ValueRangeUint { min: Some(lo), .. }, Primitive::Uint) if *lo > 0 => {
                return Some(lua_int(*lo as i128 - 1))
            }
            (Constraint::ValueRangeUint { max: Some(hi), .. }, Primitive::Uint)
                if *hi < u64::MAX =>
            {
                return Some(lua_int(*hi as i128 + 1))
            }
            // `.bits`: the lowest bit it doesn't allow.
            (Constraint::Bits(b), Primitive::Uint | Primitive::Bstr) => {
                let Some(bad) = (0u64..64).find(|n| !b.contains(n)) else {
                    continue;
                };
                if *p == Primitive::Uint {
                    return Some(lua_int((1u64 << bad) as i128));
                }
                let mut bytes = vec![0u8; bad as usize / 8 + 1];
                bytes[bad as usize / 8] = 1 << (bad % 8);
                return Some(lua_bytes(&bytes));
            }
            _ => {}
        }
    }
    None
}
