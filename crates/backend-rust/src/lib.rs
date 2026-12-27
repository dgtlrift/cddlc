/// Rust backend for cddlc.
///
/// Emits a single `.rs` file per CDDL module containing:
///   - Type declarations (structs, enums, type aliases)
///   - `minicbor::Encode` implementations (with optional dCBOR key sorting)
///   - `minicbor::Decode` implementations (with inline validation)
///   - Tag verification on decode, tag emission on encode
///   - `#![no_std]` compatible when `opts.no_std` is true
use cddlc_codegen::{
    capacity_value, constraint_to_rust_check, primitive_to_rust, to_pascal_case, to_snake_case,
    Backend, CodegenError, CodegenOptions, CodegenOutput, IndentWriter,
};
use std::collections::HashSet;

use cddlc_ir::{
    AliasDef, ArrayDef, Capacity, CborTag, Constraint, EnumDef, EnumVariant, FieldDef, FieldKey,
    IrModule, LiteralValue, MapDef, Occurrence, Primitive, StructDef, TypeDef, TypeRef,
};
use smol_str::SmolStr;

/// Rust keywords (strict, reserved and edition-2024) that cannot be plain identifiers.

/// The decoder's local variable for a field: prefixed, so a field named like one of the
/// decoder's own locals (`d`, `ctx`, `len`, `i`, `key`, `val`) can't shadow it.
fn field_local(name: &str) -> String {
    format!("f_{}", field_ident(name).trim_start_matches("r#"))
}

// ── Recursion ─────────────────────────────────────────────────────────────────

/// The type a member or variant holds inline (not in a `Vec` or map): a named
/// type, through any tag.
fn inline_named(ty: &TypeRef) -> Option<&str> {
    match ty {
        TypeRef::Named(n) => Some(n.as_str()),
        TypeRef::Tagged(_, inner) => inline_named(inner),
        // A choice is held as its first alternative (see `typeref_to_rust`).
        TypeRef::Choice(cs) => cs.first().and_then(inline_named),
        _ => None,
    }
}

thread_local! {
    /// Whether this `generate` is `--no-std`, where an array or table holds its
    /// items inline (`heapless`), so it doesn't end a cycle as a `Vec` does
    /// (dgtlrift/cddlc#245).
    static NO_STD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The types `name` holds inline: its required and optional members' and its
/// variants' named types; with `--no-std`, its repeated members', other
/// entries', items' and entries' too.
fn inline_edges<'m>(name: &str, module: &'m IrModule) -> Vec<&'m str> {
    let no_std = NO_STD.with(|n| n.get());
    match module.get(name) {
        Some(TypeDef::Struct(s)) if no_std => s
            .fields
            .iter()
            .filter_map(|f| inline_named(&f.ty))
            .chain(s.rest.iter().chain(&s.more_rests).flat_map(|r| {
                inline_named(&r.key_ty)
                    .into_iter()
                    .chain(inline_named(&r.val_ty))
            }))
            .collect(),
        Some(TypeDef::Array(a)) if no_std => inline_named(&a.element).into_iter().collect(),
        Some(TypeDef::Map(m)) if no_std => inline_named(&m.key_ty)
            .into_iter()
            .chain(inline_named(&m.val_ty))
            .collect(),
        Some(TypeDef::Struct(s)) => s
            .fields
            .iter()
            .filter(|f| matches!(f.occurrence, Occurrence::Required | Occurrence::Optional))
            .filter_map(|f| inline_named(&f.ty))
            .collect(),
        Some(TypeDef::Enum(e)) => e
            .variants
            .iter()
            .filter_map(|v| inline_named(&v.ty))
            .collect(),
        _ => vec![],
    }
}

/// Whether a member or variant of `from` holding `ty` must be a `Box`: `ty`
/// holds `from` again, inline, so the type would have infinite size
/// (dgtlrift/cddlc#139). A `Vec` or map in between already puts it on the heap.
fn is_boxed(from: &str, ty: &TypeRef, module: &IrModule) -> bool {
    let Some(start) = inline_named(ty) else {
        return false;
    };
    let mut seen: HashSet<&str> = HashSet::new();
    let mut stack = vec![start];
    while let Some(n) = stack.pop() {
        if n == from {
            return true;
        }
        if seen.insert(n) {
            stack.extend(inline_edges(n, module));
        }
    }
    false
}

/// Writes a map member's key: its text, or an integer key as an integer
/// (dgtlrift/cddlc#176).
fn key_write(key: &FieldKey) -> String {
    match key {
        FieldKey::Text(t) => format!("e.str({:?})?;", t.as_str()),
        FieldKey::Uint(n) => format!("e.u64({n})?;"),
        FieldKey::Int(n) if *n >= 0 => format!("e.u64({n})?;"),
        FieldKey::Int(n) => format!("e.i64({n})?;"),
    }
}

/// Whether any member or variant in the module is a `Box`.
fn module_has_boxes(module: &IrModule) -> bool {
    module.types.iter().any(|(name, def)| match def {
        TypeDef::Struct(s) => s.fields.iter().any(|f| {
            matches!(f.occurrence, Occurrence::Required | Occurrence::Optional)
                && is_boxed(name, &f.ty, module)
        }),
        TypeDef::Enum(e) => e.variants.iter().any(|v| is_boxed(name, &v.ty, module)),
        _ => false,
    })
}

/// A valid Rust identifier for a CDDL field name (see [`cddlc_codegen::rust_field_ident`]).
/// Serde derives strip the `r#`, and the JSON backend adds an explicit rename
/// whenever the identifier differs.
fn field_ident(name: &str) -> String {
    cddlc_codegen::rust_field_ident(name)
}

/// The literal a field or variant must equal (`cat: "kernel"` lowers to `.eq "kernel"`).
fn literal_eq(constraints: &[Constraint]) -> Option<&LiteralValue> {
    constraints.iter().find_map(|c| match c {
        Constraint::Eq(v) => Some(v),
        _ => None,
    })
}

/// The literal of a single-value field whose primitive type matches it, if any.
fn field_literal(f: &FieldDef) -> Option<&LiteralValue> {
    let lit = literal_eq(&f.constraints)?;
    let matches_ty = matches!(
        (&f.ty, lit),
        (TypeRef::Primitive(Primitive::Tstr), LiteralValue::Text(_))
            | (TypeRef::Primitive(Primitive::Uint), LiteralValue::Uint(_))
            | (
                TypeRef::Primitive(Primitive::Int),
                LiteralValue::Int(_) | LiteralValue::Uint(_)
            )
            | (TypeRef::Primitive(Primitive::Bool), LiteralValue::Bool(_))
    );
    (matches_ty && matches!(f.occurrence, Occurrence::Required | Occurrence::Optional))
        .then_some(lit)
}

/// The string of a string-literal enum variant (`"queue-empty"` in `"until" / "queue-empty"`).
fn text_literal(v: &EnumVariant) -> Option<&str> {
    match (&v.ty, literal_eq(&v.constraints)) {
        (TypeRef::Primitive(Primitive::Tstr), Some(LiteralValue::Text(t))) => Some(t.as_str()),
        _ => None,
    }
}

/// `--no-std`: a fixed-capacity `heapless::String` from the `&str` expression
/// `expr`, for literals and test values known to fit.
fn no_std_text(expr: &str) -> String {
    format!("cddlc_text({expr}).expect(\"fits its capacity\")")
}

thread_local! {
    /// The enums `lift_inline_choices` made of members' inline choices.
    static LIFTED: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

/// The module with each member whose type is an inline choice of primitives
/// or named types (`value: int / float`, `hashAlg: (int / tstr)`) given an
/// enum of its own, `<rule>-<member>`, declared before the rule. A Rust type
/// holds one alternative only (dgtlrift/cddlc#146).
fn lift_inline_choices(module: &IrModule) -> IrModule {
    fn liftable(cs: &[TypeRef]) -> bool {
        cs.len() > 1
            && cs
                .iter()
                .all(|c| matches!(c, TypeRef::Primitive(_) | TypeRef::Named(_)))
    }
    // The choice inside `ty` (under a tag), replaced by `name`.
    fn take(ty: &mut TypeRef, name: &SmolStr) -> Option<Vec<TypeRef>> {
        match ty {
            TypeRef::Choice(cs) if liftable(cs) => {
                let cs = std::mem::take(cs);
                *ty = TypeRef::Named(name.clone());
                Some(cs)
            }
            TypeRef::Tagged(_, inner) => take(inner, name),
            _ => None,
        }
    }
    let mut out = module.clone();
    out.types.clear();
    LIFTED.with(|l| l.borrow_mut().clear());
    let mut taken: std::collections::HashSet<SmolStr> = module.types.keys().cloned().collect();
    for (name, def) in &module.types {
        let mut def = def.clone();
        if let TypeDef::Struct(st) = &mut def {
            let mut slots: Vec<(&mut TypeRef, String)> = st
                .fields
                .iter_mut()
                .map(|f| {
                    let n = format!("{name}-{}", f.name);
                    (&mut f.ty, n)
                })
                .collect();
            for r in st.rest.iter_mut().chain(st.more_rests.iter_mut()) {
                slots.push((&mut r.val_ty, format!("{name}-{}-value", r.name)));
            }
            for (ty, ename) in slots {
                let mut ename: SmolStr = ename.into();
                while taken.contains(&ename) {
                    ename = format!("{ename}-choice").into();
                }
                let Some(cs) = take(ty, &ename) else { continue };
                taken.insert(ename.clone());
                LIFTED.with(|l| l.borrow_mut().insert(ename.to_string()));
                let mut seen = std::collections::HashSet::new();
                let variants = cs
                    .into_iter()
                    .map(|c| {
                        let base = match &c {
                            TypeRef::Primitive(p) => format!("{p:?}").to_lowercase(),
                            TypeRef::Named(n) => n.to_string(),
                            _ => "alt".into(),
                        };
                        let mut vname = base.clone();
                        let mut i = 1;
                        while !seen.insert(vname.clone()) {
                            i += 1;
                            vname = format!("{base}{i}");
                        }
                        EnumVariant {
                            name: vname.into(),
                            ty: c,
                            constraints: vec![],
                        }
                    })
                    .collect();
                if let Some(src) = module.sources.types.get(name).cloned() {
                    out.sources.types.insert(ename.clone(), src);
                }
                out.types.insert(
                    ename.clone(),
                    TypeDef::Enum(EnumDef {
                        name: ename,
                        variants,
                        tagged: None,
                        doc: None,
                        deprecated: false,
                    }),
                );
            }
        }
        out.types.insert(name.clone(), def);
    }
    out
}

/// The runtime's `AnyItem`: a CBOR data item of any type, held as its
/// encoding, which decoding keeps and encoding writes back unchanged
/// (dgtlrift/cddlc#178).
fn emit_any_item(w: &mut IndentWriter, opts: &CodegenOptions) {
    let (bytes, null) = if opts.no_std {
        (
            format!("heapless::Vec<u8, {}>", opts.max_str),
            "heapless::Vec::from_slice(&[0xf6]).expect(\"fits its capacity\")".to_owned(),
        )
    } else {
        ("Vec<u8>".to_owned(), "vec![0xf6]".to_owned())
    };
    w.line("/// A data item of any type (CDDL `any`), held as its CBOR encoding:");
    w.line("/// decoding keeps the item's bytes, and encoding writes them back unchanged.");
    w.line("#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]");
    w.line(&format!("pub struct AnyItem(pub {bytes});"));
    w.blank();
    w.line("impl AnyItem {");
    w.line("    /// The item's CBOR encoding.");
    w.line("    pub fn as_bytes(&self) -> &[u8] { &self.0 }");
    w.line("}");
    w.blank();
    w.line("/// `null`, the item an empty `AnyItem` would otherwise fail to be.");
    w.line("impl Default for AnyItem {");
    w.line(&format!("    fn default() -> Self {{ AnyItem({null}) }}"));
    w.line("}");
    w.blank();
    w.line("impl<C> Encode<C> for AnyItem {");
    w.line("    fn encode<W: Write>(&self, e: &mut Encoder<W>, _: &mut C) -> Result<(), EncodeError<W::Error>> {");
    w.line("        e.writer_mut().write_all(&self.0).map_err(EncodeError::write)");
    w.line("    }");
    w.line("}");
    w.blank();
    w.line("impl<'b, C> Decode<'b, C> for AnyItem {");
    w.line("    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, DecodeError> {");
    w.line("        let start = d.position();");
    w.line("        d.skip()?;");
    w.line("        let item = &d.input()[start..d.position()];");
    if opts.no_std {
        w.line("        heapless::Vec::from_slice(item).map(AnyItem).map_err(|_| DecodeError::message(\"item longer than its capacity\"))");
    } else {
        w.line("        Ok(AnyItem(item.to_vec()))");
    }
    w.line("    }");
    w.line("}");
    w.blank();
}

/// `--no-std`: a fixed-capacity `heapless::Vec<u8, N>` from the `&[u8]` expression `expr`.
fn no_std_bytes(expr: &str) -> String {
    format!("cddlc_bytes({expr}).expect(\"fits its capacity\")")
}

/// The Rust type of a primitive. `--no-std` holds text and bytes in
/// fixed-capacity `heapless` collections of `--max-str` (dgtlrift/cddlc#65).
fn rust_primitive(p: &Primitive, opts: &CodegenOptions) -> String {
    match p {
        Primitive::Tstr if opts.no_std => format!("heapless::String<{}>", opts.max_str),
        // `any` is the encoded data item (dgtlrift/cddlc#178): the runtime's
        // `AnyItem` in CBOR, and any JSON value in JSON.
        Primitive::Any if opts.is_json() => "serde_json::Value".to_owned(),
        Primitive::Any => "AnyItem".to_owned(),
        Primitive::Bstr if opts.no_std => format!("heapless::Vec<u8, {}>", opts.max_str),
        _ => primitive_to_rust(p, false).to_owned(),
    }
}

/// The variant an enum's `Default` is: the first that doesn't hold the enum
/// again, so the default doesn't build itself without end (dgtlrift/cddlc#228),
/// nor is `any`, whose default item (`null`) another variant may take; failing
/// that, the first that isn't boxed, then the first.
fn default_variant<'e>(e: &'e EnumDef, module: &IrModule) -> Option<&'e EnumVariant> {
    let unboxed = |v: &&EnumVariant| !is_boxed(&e.name, &v.ty, module);
    let any = |v: &&EnumVariant| matches!(v.ty, TypeRef::Primitive(Primitive::Any));
    e.variants
        .iter()
        .find(|v| unboxed(v) && !any(v))
        .or_else(|| e.variants.iter().find(unboxed))
        .or(e.variants.first())
}

/// Whether `name` is an array or table type, which with `--no-std` is encoded
/// and decoded by its own functions.
fn is_container(name: &str, module: Option<&IrModule>) -> bool {
    matches!(
        module.and_then(|m| m.get(name)),
        Some(TypeDef::Array(_) | TypeDef::Map(_))
    )
}

/// Whether `name` is encoded and decoded by its own `encode_<name>` /
/// `decode_<name>` functions: an array or table with `--no-std`, and always
/// an array of a repeated group, whose members sit inline (dgtlrift/cddlc#90).
fn has_codec_fns(name: &str, module: Option<&IrModule>, opts: &CodegenOptions) -> bool {
    (opts.no_std && is_container(name, module))
        || matches!(module.and_then(|m| m.get(name)), Some(TypeDef::Array(a)) if a.flat)
        || module.and_then(|m| m.get(name)).is_some_and(counted)
}

/// An array or a map whose items or entries are counted on decode (`[+ int]`,
/// `{ + tstr => tstr }`; dgtlrift/cddlc#505): minicbor's blanket impls don't,
/// so it has `decode_<name>`, which does, and `encode_<name>`.
fn counted(def: &TypeDef) -> bool {
    let bounded = |o: &Occurrence| {
        let (min, max) = cddlc_codegen::repeat_bounds(o);
        min > 0 || max.is_some()
    };
    match def {
        TypeDef::Array(a) => !a.flat && bounded(&a.occurrence),
        TypeDef::Map(m) => bounded(&m.occurrence),
        _ => false,
    }
}

/// Fails unless `n` items or entries are within `occ`'s bounds
/// (dgtlrift/cddlc#505).
fn emit_count_check(w: &mut IndentWriter, occ: &Occurrence, n: &str, of: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    if min > 0 {
        w.line(&format!(
            "if {n} < {min} {{ return Err(DecodeError::message(\"at least {min} {of}\").at(_cddlc_p0)); }}"
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if {n} > {max} {{ return Err(DecodeError::message(\"at most {max} {of}\").at(_cddlc_p0)); }}"
        ));
    }
}

/// `decode_<name>` and `encode_<name>` for a counted array or map with
/// minicbor's blanket impls: the decoder checks the count (dgtlrift/cddlc#505).
fn emit_counted_fns(w: &mut IndentWriter, name: &str, occ: &Occurrence, of: &str) {
    let type_name = to_pascal_case(name);
    let snake = to_snake_case(name);
    w.blank();
    w.line(&format!("/// Writes a `{type_name}`."));
    w.line("#[allow(unused_variables)]");
    w.line(&format!(
        "pub fn encode_{snake}<CddlcC, CddlcW: Write>(val: &{type_name}, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {{"
    ));
    w.line("    e.encode_with(val, ctx)?;");
    w.line("    Ok(())");
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a `{type_name}`, checking how many {of} it has."
    ));
    w.line(&format!(
        "pub fn decode_{snake}(d: &mut Decoder<'_>, ctx: &mut ()) -> Result<{type_name}, DecodeError> {{"
    ));
    w.indent();
    w.line("let _cddlc_p0 = d.position();");
    w.line(&format!("let out: {type_name} = d.decode_with(ctx)?;"));
    emit_count_check(w, occ, "out.len()", of);
    w.line("Ok(out)");
    w.dedent();
    w.line("}");
}

/// The integer of an integer-literal enum variant (the `2` in `1 / 2 / 3`).
fn int_literal(v: &EnumVariant) -> Option<&LiteralValue> {
    match (&v.ty, literal_eq(&v.constraints)) {
        (
            TypeRef::Primitive(Primitive::Uint | Primitive::Int),
            Some(lit @ (LiteralValue::Uint(_) | LiteralValue::Int(_))),
        ) => Some(lit),
        _ => None,
    }
}

/// The CDDL string for a `tstr` enum variant: its literal, or (for variants without
/// one) the historical lowercased-name fallback.
fn variant_str(v: &EnumVariant) -> String {
    cddlc_codegen::enum_variant_text(v)
}

/// A Rust expression for a literal value, as an owned field value.
fn literal_value_expr(lit: &LiteralValue, no_std: bool) -> String {
    match lit {
        LiteralValue::Text(t) if no_std => no_std_text(&format!("{t:?}")),
        LiteralValue::Bytes(b) if no_std => no_std_bytes(&format!("&{b:?}")),
        LiteralValue::Text(t) => format!("{t:?}.to_string()"),
        LiteralValue::Uint(n) => format!("{n}u64"),
        LiteralValue::Int(n) => format!("{n}i64"),
        LiteralValue::Bool(b) => b.to_string(),
        LiteralValue::Float(f) => format!("{f:?}"),
        LiteralValue::Null => "()".into(),
        LiteralValue::Bytes(b) => format!("vec!{b:?}"),
    }
}

/// Name of the JSON marker type for a literal member, avoiding module type names.
fn marker_name(owner: &str, member: &str, module: &IrModule) -> String {
    let base = format!("{}{}", to_pascal_case(owner), to_pascal_case(member));
    if module.types.keys().any(|k| to_pascal_case(k) == base) {
        format!("{base}Literal")
    } else {
        base
    }
}

pub struct RustBackend;

impl Backend for RustBackend {
    fn language_name(&self) -> &str {
        "Rust"
    }
    fn file_extension(&self) -> &str {
        "rs"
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
        cddlc_codegen::check_rest_keys(module, opts, "Rust", true)?;
        cddlc_codegen::check_several_rests(module, "Rust", opts)?;
        NO_STD.with(|n| n.set(opts.no_std));
        // A member whose type is an inline choice holds any alternative, in
        // an enum of its own (dgtlrift/cddlc#146).
        // A rule whose type would hide one the crate uses (`result` →
        // `Result`) is `<module>-<rule>` (dgtlrift/cddlc#191).
        let renamed =
            cddlc_codegen::rename_types(module, &cddlc_codegen::rust_reserved_renames(module));
        let lifted = lift_inline_choices(&renamed);
        let module = &lifted;
        let fmt_tag = if opts.is_json() { "json" } else { "cbor" };
        let crate_name = format!("{}-{fmt_tag}", module.name);
        let lib_src = if opts.is_json() {
            emit_module_json(module, opts)
        } else {
            emit_module(module, opts)
        };
        let tests_src = if opts.is_json() {
            emit_roundtrip_tests_json(module, opts)
        } else {
            emit_roundtrip_tests(module, opts)
        };
        let cargo_toml = emit_cargo_toml(
            &crate_name,
            opts,
            module_has_boxes(module),
            module_has_several_rests(module),
        )
        .replace(
            "minicbor = { version = \"2.3\", features = [\"derive\"",
            if module_has_float16(module) {
                "minicbor = { version = \"2.3\", features = [\"derive\", \"half\""
            } else {
                "minicbor = { version = \"2.3\", features = [\"derive\""
            },
        );

        Ok(CodegenOutput {
            files: vec![
                cddlc_codegen::GeneratedFile {
                    path: format!("{}/Cargo.toml", crate_name),
                    content: cargo_toml,
                },
                cddlc_codegen::GeneratedFile {
                    path: format!("{}/src/lib.rs", crate_name),
                    content: lib_src,
                },
                cddlc_codegen::GeneratedFile {
                    path: format!("{}/tests/roundtrip.rs", crate_name),
                    content: tests_src,
                },
                // Generated code: `cargo fmt` leaves it as cddlc writes it.
                cddlc_codegen::GeneratedFile {
                    path: format!("{}/rustfmt.toml", crate_name),
                    content: cddlc_codegen::RUSTFMT_TOML.to_owned(),
                },
            ],
        })
    }
}

// ── Module emit ───────────────────────────────────────────────────────────────

fn emit_module(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(4);

    // File header
    emit_header(&mut w, module, opts);
    if module_has_boxes(module) {
        w.line("// A recursive type holds a `Box`: no-std needs `alloc` (dgtlrift/cddlc#139).");
        w.line("#[cfg(feature = \"no-std\")]");
        w.line("extern crate alloc;");
        w.line("#[cfg(feature = \"no-std\")]");
        w.line("#[allow(unused_imports)]");
        w.line("use alloc::boxed::Box;");
        w.blank();
    }
    if cddlc_codegen::module_uses_bits(module) {
        w.blank();
        emit_bits_check(&mut w, module);
    }

    // Each type definition
    for (_, def) in &module.types {
        w.blank();
        match def {
            TypeDef::Struct(s) => emit_struct(&mut w, s, opts, module),
            TypeDef::Enum(e) => emit_enum(&mut w, e, opts, module),
            TypeDef::Array(a) => emit_array(&mut w, a, opts, module),
            TypeDef::Alias(a) => emit_alias(&mut w, a, opts),
            TypeDef::Map(m) => emit_map(&mut w, m, opts, module),
        }
    }

    w.finish()
}

/// The `BitsCheck` trait `.bits` checks call (dgtlrift/cddlc#107): only the
/// bits the mask allows are set, bit `n` being bit `n % 8` of byte `n / 8`.
fn emit_bits_check(w: &mut IndentWriter, module: &IrModule) {
    // In a module of its own, imported anonymously so the `.bits_ok` calls
    // resolve without the name; re-exported unless a rule takes it
    // (dgtlrift/cddlc#149).
    w.line("/// The `.bits` check, apart from the schema's types.");
    w.line("pub mod cddlc_bits {");
    w.indent();
    w.line("/// `.bits`: only the bits `allowed` has set may be set (bit n is bit n % 8 of byte n / 8).");
    w.line("pub trait BitsCheck {");
    w.indent();
    w.line("fn bits_ok(&self, allowed: &[u8]) -> bool;");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("impl BitsCheck for u64 {");
    w.indent();
    w.line("fn bits_ok(&self, allowed: &[u8]) -> bool {");
    w.indent();
    w.line("(0..64).all(|n| self >> n & 1 == 0 || allowed.get(n / 8).is_some_and(|b| b >> (n % 8) & 1 == 1))");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("impl BitsCheck for [u8] {");
    w.indent();
    w.line("fn bits_ok(&self, allowed: &[u8]) -> bool {");
    w.indent();
    w.line("self.iter().enumerate().all(|(i, b)| b & !allowed.get(i).copied().unwrap_or(0) == 0)");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.line("#[allow(unused_imports)]");
    w.line("use cddlc_bits::BitsCheck as _;");
    if !module
        .types
        .keys()
        .any(|n| to_pascal_case(n) == "BitsCheck")
    {
        w.line("pub use cddlc_bits::BitsCheck;");
    }
}

fn emit_header(w: &mut IndentWriter, module: &IrModule, opts: &CodegenOptions) {
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Runtime: minicbor");
    if opts.dcbor {
        w.line("// Encoding: deterministic (dCBOR)");
    }
    w.blank();

    // no_std is always feature-gated so the crate works in both environments
    w.line("#![cfg_attr(feature = \"no-std\", no_std)]");
    w.blank();

    w.line("use minicbor::{Decode, Decoder, Encode, Encoder};");
    w.line("use minicbor::decode::Error as DecodeError;");
    w.line("use minicbor::encode::Error as EncodeError;");
    w.line("use minicbor::encode::Write;");
    w.blank();

    if opts.no_std {
        // Text and bytes live in fixed-capacity heapless collections (dgtlrift/cddlc#65).
        w.line("/// A `tstr` in a fixed-capacity string; fails if it is longer.");
        w.line("#[doc(hidden)]");
        w.line("pub fn cddlc_text<const N: usize>(s: &str) -> Result<heapless::String<N>, DecodeError> {");
        w.indent();
        w.line("heapless::String::try_from(s).map_err(|_| DecodeError::message(\"text longer than its capacity\"))");
        w.dedent();
        w.line("}");
        w.blank();
        w.line("/// A `bstr` in a fixed-capacity byte vector; fails if it is longer.");
        w.line("#[doc(hidden)]");
        w.line("pub fn cddlc_bytes<const N: usize>(b: &[u8]) -> Result<heapless::Vec<u8, N>, DecodeError> {");
        w.indent();
        w.line("heapless::Vec::from_slice(b).map_err(|_| DecodeError::message(\"byte string longer than its capacity\"))");
        w.dedent();
        w.line("}");
        w.blank();
    }

    if cddlc_codegen::module_uses_any(module) {
        emit_any_item(w, opts);
    }

    // dCBOR: maps in their keys' order (dgtlrift/cddlc#506).
    if opts.dcbor && !opts.is_json() {
        for l in RUST_DCBOR_SORT.lines() {
            if l.is_empty() {
                w.blank();
            } else {
                w.line(l);
            }
        }
        w.blank();
    }

    if module_matches_records(module) {
        emit_match_fn(w);
    }

    // Error types, in a module of their own so a rule of the same name
    // (WebDriver BiDi's `ErrorCode`) can't collide with them; re-exported at
    // the crate root unless a schema type takes the name (dgtlrift/cddlc#149).
    w.line("/// cddlc's runtime types, apart from the schema's.");
    w.line(&format!("pub mod {RUNTIME_MOD} {{"));
    w.indent();
    w.line("/// Field-level decode error.");
    w.line("#[derive(Debug, Clone, PartialEq)]");
    w.line("pub struct FieldError {");
    w.indent();
    w.line("pub code:  ErrorCode,");
    w.line("pub field: &'static str,");
    w.line("pub index: Option<usize>,");
    w.dedent();
    w.line("}");
    w.blank();

    w.line("#[derive(Debug, Clone, Copy, PartialEq, Eq)]");
    w.line("pub enum ErrorCode {");
    w.indent();
    w.line("UnexpectedType,");
    w.line("UnexpectedValue,");
    w.line("MissingField,");
    w.line("Overflow,");
    w.line("InvalidUtf8,");
    w.line("UnknownField,");
    w.line("Truncated,");
    w.line("DepthLimit,");
    w.line("TagMismatch,");
    w.line("ValidationFailed,");
    w.dedent();
    w.line("}");
    if module_has_several_rests(module) {
        emit_wire_order_type(w);
    }
    if !opts.is_json() {
        w.blank();
        for l in DECODE_ERRORS.lines() {
            if l.is_empty() {
                w.blank();
            } else {
                w.line(l);
            }
        }
    }
    w.dedent();
    w.line("}");
    let free: Vec<&str> = RUNTIME_TYPES
        .iter()
        .copied()
        .filter(|t| !module.types.keys().any(|n| to_pascal_case(n) == *t))
        .collect();
    if !free.is_empty() {
        w.line(&format!("pub use {RUNTIME_MOD}::{{{}}};", free.join(", ")));
    }
}

/// Whether a map in the module has several members with computed keys.
fn module_has_several_rests(module: &IrModule) -> bool {
    module
        .types
        .values()
        .any(|t| matches!(t, TypeDef::Struct(s) if !s.more_rests.is_empty()))
}

/// The order a map's other entries were decoded in (dgtlrift/cddlc#136). It
/// takes no part in comparisons, so a value built in code equals the same
/// value decoded.
fn emit_wire_order_type(w: &mut IndentWriter) {
    w.blank();
    w.line("/// The order a map's other entries were decoded in: which computed");
    w.line("/// member each went to, and its key. It takes no part in comparisons,");
    w.line("/// so a value built in code equals the same value decoded.");
    w.line("#[derive(Debug, Clone, Default)]");
    w.line("pub struct WireOrder<L>(pub L);");
    w.blank();
    w.line("impl<L> PartialEq for WireOrder<L> {");
    w.line("    fn eq(&self, _: &Self) -> bool {");
    w.line("        true");
    w.line("    }");
    w.line("}");
}

/// The module holding cddlc's runtime types (snake_case, so no rule's
/// PascalCase type can take its name), and the types in it.
const RUNTIME_MOD: &str = "cddlc_runtime";

/// Decode errors that say where and why (dgtlrift/cddlc#164): minicbor's error
/// has the position of the item that failed (the generated code gives its own
/// errors one too), and `explain` walks the input to that position for the path
/// from the root, the item's offset (its tags included) and the item found.
const DECODE_ERRORS: &str = include_str!("decode_errors.rs.txt");
const RUNTIME_TYPES: &[&str] = &["ErrorCode", "FieldError"];

// ── Struct ────────────────────────────────────────────────────────────────────

/// The Rust type of a map's other entries (`* tstr => V`, dgtlrift/cddlc#82):
/// a `BTreeMap` from text, or with `--no-std` a `heapless::LinearMap`.
fn rest_type(r: &cddlc_ir::MapRest, opts: &CodegenOptions) -> String {
    let (key, val) = rest_key_value(r, opts);
    if opts.no_std {
        format!(
            "heapless::LinearMap<{key}, {val}, {}>",
            rest_capacity(r, opts)
        )
    } else {
        format!("std::collections::BTreeMap<{key}, {val}>")
    }
}

/// How many entries a computed member holds with `--no-std`.
fn rest_capacity(r: &cddlc_ir::MapRest, opts: &CodegenOptions) -> usize {
    capacity_value(
        r.occurrence
            .capacity()
            .unwrap_or(&Capacity::Bounded(opts.max_array)),
        opts.max_array,
    )
}

/// The Rust types of a computed member's keys and values.
fn rest_key_value(r: &cddlc_ir::MapRest, opts: &CodegenOptions) -> (String, String) {
    if opts.no_std {
        let val = match &r.val_ty {
            TypeRef::Tagged(_, inner) => typeref_to_rust(inner, opts),
            other => typeref_to_rust(other, opts),
        };
        (rest_key_held(r, opts), val)
    } else {
        (rest_key_rust(r, opts), rest_value_heap(&r.val_ty, opts))
    }
}

/// The names a map with several computed members gets for walking its other
/// entries in wire order (dgtlrift/cddlc#136): the enum of a member and its
/// key, the enum of a member, its key and its value, and the field holding
/// the order.
struct WireOrderNames {
    key: String,
    entry: String,
    field: String,
}

fn wire_order_names(s: &StructDef, module: &IrModule) -> WireOrderNames {
    let base = to_pascal_case(&s.name);
    let taken = |n: &str| module.types.keys().any(|t| to_pascal_case(t) == n);
    let free = |n: String| {
        if taken(&n) {
            format!("Cddlc{n}")
        } else {
            n
        }
    };
    let field = if s
        .fields
        .iter()
        .any(|f| field_ident(&f.name) == "other_order")
        || s.rest
            .iter()
            .chain(&s.more_rests)
            .any(|r| field_ident(&r.name) == "other_order")
    {
        "cddlc_other_order".to_string()
    } else {
        "other_order".to_string()
    };
    WireOrderNames {
        key: free(format!("{base}OtherKey")),
        entry: free(format!("{base}Other")),
        field,
    }
}

/// The type of the field holding a map's other entries' wire order.
fn wire_order_type(s: &StructDef, names: &WireOrderNames, opts: &CodegenOptions) -> String {
    let list = if opts.no_std {
        let cap = s
            .rest
            .iter()
            .chain(&s.more_rests)
            .map(|r| rest_capacity(r, opts))
            .sum::<usize>();
        format!("heapless::Vec<{}, {cap}>", names.key)
    } else {
        format!("Vec<{}>", names.key)
    };
    format!("{RUNTIME_MOD}::WireOrder<{list}>")
}

/// The Rust type of a map's other entries' keys: `String`, or an integer or
/// an enum of integers and text (COSE's `label`, dgtlrift/cddlc#136).
/// The local a computed member's entries are read into: `rest`, `rest_2`, ...
fn rest_local(i: usize) -> String {
    if i == 0 {
        "rest".into()
    } else {
        format!("rest_{}", i + 1)
    }
}

/// The type a computed member's keys are held as.
fn rest_key_held(r: &cddlc_ir::MapRest, opts: &CodegenOptions) -> String {
    match (&r.key_ty, opts.no_std) {
        (TypeRef::Primitive(Primitive::Tstr), true) => {
            format!("heapless::String<{}>", opts.max_str)
        }
        _ => rest_key_rust(r, opts),
    }
}

/// An entry no named member takes, in a map with several members with
/// computed keys (dgtlrift/cddlc#136): each member in turn, in schema order,
/// reads the key again, from where it starts, as its key type; the first
/// that has room and reads it takes the entry.
fn emit_routed_entry(
    w: &mut IndentWriter,
    s: &StructDef,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    let names = wire_order_names(s, module);
    w.line("_ => {");
    w.indent();
    w.line("let mut routed = false;");
    for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        let local = rest_local(i);
        let mut room = Vec::new();
        if let (_, Some(max)) = cddlc_ir::member_bounds(&r.occurrence) {
            room.push(format!("({local}.len() as u64) < {max}"));
        }
        if opts.no_std {
            room.push(format!("{local}.len() < {local}.capacity()"));
        }
        room.push("!routed".into());
        w.line(&format!("if {} {{", room.join(" && ")));
        w.indent();
        w.line("let mut kd = key_start.clone();");
        let read = if cddlc_codegen::rest_keys_are_text(r, module) {
            if opts.no_std {
                "cddlc_text(kd.str()?)?".to_string()
            } else {
                "kd.str()?.to_string()".to_string()
            }
        } else {
            decode_expr_for_in_module(&r.key_ty, opts, Some(module))
                .replace("(d,", "(&mut kd,")
                .replace("d.", "kd.")
        };
        w.line(&format!(
            "let k = (|| -> Result<{}, DecodeError> {{ Ok({read}) }})();",
            rest_key_held(r, opts)
        ));
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: Vec<String> = r
            .key_constraints
            .iter()
            .filter_map(|c| cddlc_codegen::constraint_to_rust_check(c, "k.as_str()"))
            .collect();
        if key_ok.is_empty() {
            w.line("if let Ok(k) = k {");
        } else {
            w.line(&format!(
                "if let Some(k) = k.ok().filter(|k| {}) {{",
                key_ok.join(" && ")
            ));
        }
        w.indent();
        // A key seen before replaces the entry, keeping its place.
        let var = format!("{}::{}", names.key, to_pascal_case(&r.name));
        w.line("let held = k.clone();");
        if opts.no_std {
            w.line(&format!(
                "let _cddlc_pv = d.position(); let val = {};",
                decode_expr_for_in_module(&r.val_ty, opts, Some(module))
            ));
            w.line(&format!("if {local}.insert(k, val).map_err(|_| DecodeError::message(\"map larger than its capacity\"))?.is_none() {{"));
            w.line(&format!("    cddlc_order.push({var}(held)).map_err(|_| DecodeError::message(\"map larger than its capacity\"))?;"));
            w.line("}");
        } else {
            w.line(&format!(
                "if {local}.insert(k, d.decode()?).is_none() {{ cddlc_order.push({var}(held)); }}"
            ));
        }
        w.line("routed = true;");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }
    w.line(&format!(
        "if !routed {{ return Err(DecodeError::message(\"no other members ({})\").at(d.position())); }}",
        s.name
    ));
    w.dedent();
    w.line("}");
}

fn rest_key_rust(r: &cddlc_ir::MapRest, opts: &CodegenOptions) -> String {
    match &r.key_ty {
        TypeRef::Primitive(Primitive::Tstr) => "String".into(),
        other => typeref_to_rust(other, opts),
    }
}

/// A test key for a map's other entries that no named member has: `"k"`, or
/// 1000 for integer keys, through an enum's integer variant.
fn rest_test_key(r: &cddlc_ir::MapRest, module: &IrModule, opts: &CodegenOptions) -> String {
    let text = || {
        if opts.no_std {
            no_std_text("\"k\"")
        } else {
            "\"k\".to_string()".into()
        }
    };
    // An inline choice is typed as its first alternative (`rest_key_rust`):
    // RFC 9581's `* (int/tstr) => any` is `i64` (dgtlrift/cddlc#435).
    let key_ty = match &r.key_ty {
        TypeRef::Choice(cs) => cs.first().unwrap_or(&r.key_ty),
        t => t,
    };
    match key_ty {
        TypeRef::Primitive(Primitive::Uint) => "1000u64".into(),
        TypeRef::Primitive(Primitive::Int) => "1000i64".into(),
        TypeRef::Named(n) => match module.get(n) {
            Some(TypeDef::Enum(e)) => {
                let enum_name = to_pascal_case(n);
                match e.variants.iter().find(|v| {
                    matches!(v.ty, TypeRef::Primitive(Primitive::Int | Primitive::Uint))
                        && literal_eq(&v.constraints).is_none()
                }) {
                    Some(v) => {
                        let lit = if matches!(v.ty, TypeRef::Primitive(Primitive::Uint)) {
                            "1000u64"
                        } else if negative_only(&v.constraints) {
                            "-1000i64"
                        } else {
                            "1000i64"
                        };
                        format!("{enum_name}::{}({lit})", to_pascal_case(&v.name))
                    }
                    None => format!("{enum_name}::default()"),
                }
            }
            // A constrained alias is a newtype; `nint`'s keys are negative.
            Some(TypeDef::Alias(a)) if matches!(a.ty, TypeRef::Primitive(Primitive::Int)) => {
                let lit = if negative_only(&a.constraints) {
                    "-1000i64"
                } else {
                    "1000i64"
                };
                if a.constraints.is_empty() {
                    lit.into()
                } else {
                    format!("{}({lit})", to_pascal_case(n))
                }
            }
            Some(TypeDef::Alias(a)) if matches!(a.ty, TypeRef::Primitive(Primitive::Uint)) => {
                if a.constraints.is_empty() {
                    "1000u64".into()
                } else {
                    format!("{}(1000u64)", to_pascal_case(n))
                }
            }
            _ => text(),
        },
        _ => text(),
    }
}

/// An integer alternative's value: 0, or -1 for `nint` (dgtlrift/cddlc#136).
fn int_variant_value(v: &EnumVariant) -> String {
    if negative_only(&v.constraints) {
        "-1i64".into()
    } else {
        "0i64".into()
    }
}

/// Whether an integer's constraints allow only negative values (`nint`).
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { max: Some(m), .. } if *m < 0))
}

/// A value of a map's other entries outside `--no-std`, as minicbor encodes it:
/// a bstr is a `ByteVec`, a tagged value a `Tagged`.
fn rest_value_heap(ty: &TypeRef, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Tagged(tag, inner) => format!(
            "minicbor::data::Tagged<{}, {}>",
            tag.0,
            rest_value_heap(inner, opts)
        ),
        other if is_bstr(other) => "minicbor::bytes::ByteVec".to_owned(),
        other => typeref_to_rust(other, opts),
    }
}

/// A test value for a map's other entries: one entry under a key no named
/// member has.
/// A test value for `s`'s `i`th computed member: one entry, with a text key
/// that member takes back (dgtlrift/cddlc#136).
fn rest_test_value(s: &StructDef, i: usize, module: &IrModule, opts: &CodegenOptions) -> String {
    let r = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .nth(i)
        .expect("a computed member");
    // A plain alias of a byte string is a `ByteVec` outside `--no-std`, which
    // has no `Default` (dgtlrift/cddlc#179).
    let val = match plain_alias(&r.val_ty, Some(module)) {
        TypeRef::Primitive(Primitive::Bstr)
            if !opts.no_std && !matches!(r.val_ty, TypeRef::Primitive(_)) =>
        {
            "minicbor::bytes::ByteVec::from(Vec::<u8>::new())".to_owned()
        }
        resolved => primitive_default_expr(resolved, opts),
    };
    let key = match &r.key_ty {
        TypeRef::Primitive(Primitive::Tstr) => {
            let k = format!("{:?}", cddlc_codegen::rest_text_key(s, i, 0));
            if opts.no_std {
                no_std_text(&k)
            } else {
                format!("{k}.to_string()")
            }
        }
        _ => rest_test_key(r, module, opts),
    };
    if opts.no_std {
        format!(
            "{{ let mut m = {}::new(); m.insert({key}, {val}).expect(\"capacity\"); m }}",
            rest_type(r, opts).split('<').next().unwrap_or_default(),
        )
    } else {
        format!("{{ let mut m = std::collections::BTreeMap::new(); m.insert({key}, ({val}).into()); m }}")
    }
}

/// A required member's default when an empty or zero one doesn't decode: its
/// literal, or text its `.regexp` takes (dgtlrift/cddlc#351).
fn required_default(f: &FieldDef, opts: &CodegenOptions) -> Option<String> {
    // A repeated member that needs items has its fewest, each its type's
    // default, so a default value encodes, nested too (RFC 8990's
    // `divert-option = [O_DIVERT, +locator-option]`, dgtlrift/cddlc#438).
    if f.occurrence.is_repeated() {
        let min = cddlc_codegen::repeat_bounds(&f.occurrence).0;
        return (min > 0)
            .then(|| format!("core::iter::repeat_with(Default::default).take({min}).collect()"));
    }
    if let Some(lit) = field_literal(f) {
        return Some(literal_value_expr(lit, opts.no_std));
    }
    regexp_value(f, opts)
        .or_else(|| float_value(&f.ty, &f.constraints, 0.0))
        .or_else(|| int_range_value(&f.ty, &f.constraints))
}

/// An integer inside a member's bounds, as a Rust literal, when 0 isn't
/// (RFC 9171's `block-number: (uint .gt 1)` is 2, dgtlrift/cddlc#440).
fn int_range_value(ty: &TypeRef, constraints: &[Constraint]) -> Option<String> {
    let TypeRef::Primitive(p @ (Primitive::Uint | Primitive::Int)) = ty else {
        return None;
    };
    match cddlc_codegen::constrained_sample(p, constraints)? {
        cddlc_codegen::SampleValue::Uint(0) | cddlc_codegen::SampleValue::Int(0) => None,
        cddlc_codegen::SampleValue::Uint(n) => Some(n.to_string()),
        cddlc_codegen::SampleValue::Int(n) => Some(n.to_string()),
        _ => None,
    }
}

/// A float inside a member's or alias's bounds, as a Rust literal, when 0.0
/// isn't (`float32 .gt 0` is 1.0; dgtlrift/cddlc#360). With `preferred` 1.5,
/// the explicit test's value.
fn float_value(ty: &TypeRef, constraints: &[Constraint], preferred: f64) -> Option<String> {
    let TypeRef::Primitive(p) = ty else {
        return None;
    };
    if !is_float(p) {
        return None;
    }
    let v = cddlc_ir::float_range_sample(constraints, preferred)?;
    if v == preferred && preferred == 0.0 {
        return None;
    }
    let width = if matches!(p, Primitive::Float16 | Primitive::Float32) {
        "f32"
    } else {
        "f64"
    };
    Some(format!("{v:?}{width}"))
}

/// Text a text member's `.regexp` takes, as the member's Rust value.
fn regexp_value(f: &FieldDef, opts: &CodegenOptions) -> Option<String> {
    if !matches!(f.ty, TypeRef::Primitive(Primitive::Tstr)) {
        return None;
    }
    let t = cddlc_codegen::regexp_text_sample(&f.constraints)?;
    Some(literal_value_expr(
        &LiteralValue::Text(t.into()),
        opts.no_std,
    ))
}

fn emit_struct(w: &mut IndentWriter, s: &StructDef, opts: &CodegenOptions, module: &IrModule) {
    emit_doc(w, s.doc.as_deref());
    if s.deprecated {
        w.line("#[deprecated]");
    }

    let has_required_literal = s.fields.iter().any(|f| {
        !matches!(f.occurrence, Occurrence::Optional) && required_default(f, opts).is_some()
    });
    if has_required_literal {
        w.line("#[derive(Debug, Clone, PartialEq)]");
    } else {
        w.line("#[derive(Debug, Clone, PartialEq, Default)]");
    }
    w.line(&format!("pub struct {} {{", to_pascal_case(&s.name)));
    w.indent();
    for f in &s.fields {
        emit_doc(w, f.doc.as_deref());
        let ty_str = member_type(&s.name, f, opts, module);
        w.line(&format!("pub {}: {},", field_ident(&f.name), ty_str));
    }
    if let Some(r) = &s.rest {
        w.line("/// The map's other entries.");
        w.line(&format!(
            "pub {}: {},",
            field_ident(&r.name),
            rest_type(r, opts)
        ));
    }
    // Each other member with a computed key's entries (dgtlrift/cddlc#136).
    for r in &s.more_rests {
        w.line(&format!(
            "/// Other entries {} doesn't take, whose keys are {}.",
            field_ident(&s.rest.as_ref().map_or("", |r| r.name.as_str())),
            cddlc_codegen::cddl_type_text(&r.key_ty)
        ));
        w.line(&format!(
            "pub {}: {},",
            field_ident(&r.name),
            rest_type(r, opts)
        ));
    }
    let wire = (!s.more_rests.is_empty()).then(|| wire_order_names(s, module));
    if let Some(names) = &wire {
        w.line("/// The order the other entries were decoded in; see `others`.");
        w.line(&format!(
            "pub {}: {},",
            names.field,
            wire_order_type(s, names, opts)
        ));
    }
    w.dedent();
    w.line("}");

    // Literal fields default to their literal, so `Default` values decode again.
    if has_required_literal {
        w.blank();
        w.line(&format!("impl Default for {} {{", to_pascal_case(&s.name)));
        w.indent();
        w.line("fn default() -> Self {");
        w.indent();
        w.line("Self {");
        w.indent();
        for f in &s.fields {
            let val = match required_default(f, opts) {
                Some(v) if !matches!(f.occurrence, Occurrence::Optional) => v,
                _ => "Default::default()".into(),
            };
            w.line(&format!("{}: {val},", field_ident(&f.name)));
        }
        for r in s.rest.iter().chain(&s.more_rests) {
            w.line(&format!("{}: Default::default(),", field_ident(&r.name)));
        }
        if let Some(names) = &wire {
            w.line(&format!("{}: Default::default(),", names.field));
        }
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }

    w.blank();
    emit_struct_encode(w, s, opts, module);
    w.blank();
    emit_struct_decode(w, s, opts, module);
    if let Some(names) = &wire {
        w.blank();
        emit_wire_order(w, s, names, opts);
    }
}

/// A map with several computed members' walk over its other entries in wire
/// order, with the member each went to (dgtlrift/cddlc#136).
fn emit_wire_order(
    w: &mut IndentWriter,
    s: &StructDef,
    names: &WireOrderNames,
    opts: &CodegenOptions,
) {
    let type_name = to_pascal_case(&s.name);
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    let (key, entry) = (&names.key, &names.entry);
    w.line(&format!(
        "/// A computed member of `{type_name}` and the key of an entry it took."
    ));
    w.line("#[derive(Debug, Clone, PartialEq)]");
    w.line(&format!("pub enum {key} {{"));
    w.indent();
    for r in &rests {
        w.line(&format!(
            "{}({}),",
            to_pascal_case(&r.name),
            rest_key_value(r, opts).0
        ));
    }
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// An other entry of `{type_name}`: the computed member it went to, its key and its value."
    ));
    w.line("#[derive(Debug, Clone, Copy)]");
    w.line(&format!("pub enum {entry}<'a> {{"));
    w.indent();
    for r in &rests {
        let (k, v) = rest_key_value(r, opts);
        w.line(&format!("{}(&'a {k}, &'a {v}),", to_pascal_case(&r.name)));
    }
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("impl {type_name} {{"));
    w.indent();
    w.line("/// The other entries in the order they were decoded, with the computed");
    w.line("/// member each went to; then those added since, each member's in turn.");
    w.line(&format!(
        "pub fn others(&self) -> impl Iterator<Item = {entry}<'_>> + '_ {{"
    ));
    w.indent();
    w.line(&format!("let order = &self.{}.0;", names.field));
    w.line("let listed = order.iter().filter_map(move |o| match o {");
    w.indent();
    for r in &rests {
        let (var, field) = (to_pascal_case(&r.name), field_ident(&r.name));
        let find = if opts.no_std {
            format!("self.{field}.iter().find(|(x, _)| *x == k)")
        } else {
            format!("self.{field}.get_key_value(k)")
        };
        w.line(&format!(
            "{key}::{var}(k) => {find}.map(|(k, v)| {entry}::{var}(k, v)),"
        ));
    }
    w.dedent();
    w.line("});");
    w.line("listed");
    w.indent();
    for r in &rests {
        let (var, field) = (to_pascal_case(&r.name), field_ident(&r.name));
        w.line(&format!(".chain(self.{field}.iter().filter(move |(k, _)| !order.iter().any(|o| matches!(o, {key}::{var}(x) if x == *k))).map(|(k, v)| {entry}::{var}(k, v)))"));
    }
    w.dedent();
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// dCBOR (dgtlrift/cddlc#506): `dcbor_sort` puts every map's entries in the
/// order of their encoded keys (RFC 8949 §4.2.1), in place: a `BTreeMap`
/// table is in its keys' order, and other entries follow the named members.
const RUST_DCBOR_SORT: &str = r#"/// Puts every map's entries in the CBOR item in `buf` in the order of their
/// encoded keys, dCBOR's (RFC 8949 §4.2.1), in place. A map struct does it
/// as it encodes (with `std`); a table encoded on its own (a `BTreeMap`) or
/// with `no-std` needs it after encoding.
pub fn dcbor_sort(buf: &mut [u8]) {
    let _ = cddlc_dcbor_sort_at(buf, 0);
}

fn cddlc_dcbor_head(b: &[u8], i: usize) -> Option<(u8, u64, bool, usize)> {
    let ib = *b.get(i)?;
    let (mt, ai) = (ib >> 5, ib & 31);
    let mut j = i + 1;
    let mut v = u64::from(ai);
    if (24..=27).contains(&ai) {
        let n = 1usize << (ai - 24);
        v = b.get(j..j + n)?.iter().fold(0u64, |a, &x| (a << 8) | u64::from(x));
        j += n;
    } else if (28..=30).contains(&ai) {
        return None;
    }
    Some((mt, v, ai == 31, j))
}

fn cddlc_dcbor_end(b: &[u8], i: usize) -> Option<usize> {
    let (mt, v, indef, j) = cddlc_dcbor_head(b, i)?;
    if indef && mt != 7 {
        let mut k = j;
        while *b.get(k)? != 0xff {
            k = cddlc_dcbor_end(b, k)?;
        }
        return Some(k + 1);
    }
    match mt {
        2 | 3 => {
            let e = j.checked_add(usize::try_from(v).ok()?)?;
            (e <= b.len()).then_some(e)
        }
        4 | 5 => {
            let mut k = j;
            for _ in 0..if mt == 4 { v } else { v.checked_mul(2)? } {
                k = cddlc_dcbor_end(b, k)?;
            }
            Some(k)
        }
        6 => cddlc_dcbor_end(b, j),
        _ => Some(j),
    }
}

fn cddlc_dcbor_sort_at(b: &mut [u8], i: usize) -> Option<usize> {
    let end = cddlc_dcbor_end(b, i)?;
    let (mt, v, indef, j) = cddlc_dcbor_head(b, i)?;
    if mt == 6 {
        cddlc_dcbor_sort_at(b, j)?;
    } else if mt == 4 || mt == 5 {
        let mut items = 0u64;
        let mut k = j;
        while if indef { b[k] != 0xff } else { items < if mt == 4 { v } else { v.saturating_mul(2) } } {
            k = cddlc_dcbor_sort_at(b, k)?;
            items += 1;
        }
        if mt == 5 {
            // Bubble sort, an entry swapped with the next by rotating them.
            let mut swapped = true;
            while swapped {
                swapped = false;
                let mut a = j;
                for _ in 1..items / 2 {
                    let ak = cddlc_dcbor_end(b, a)?;
                    let c = cddlc_dcbor_end(b, ak)?;
                    let ck = cddlc_dcbor_end(b, c)?;
                    let ce = cddlc_dcbor_end(b, ck)?;
                    if b[a..ak] > b[c..ck] {
                        b[a..ce].rotate_left(c - a);
                        a += ce - c;
                        swapped = true;
                    } else {
                        a = c;
                    }
                }
            }
        }
    }
    Some(end)
}"#;

/// Whether a member of this type holds a table (a `BTreeMap`, written in its
/// keys' order, not dCBOR's): through aliases, arrays and choices.
fn holds_table(ty: &TypeRef, module: &IrModule, depth: usize) -> bool {
    match ty {
        TypeRef::Named(n) if depth < 32 => match module.get(n) {
            Some(TypeDef::Map(_)) => true,
            Some(TypeDef::Alias(a)) => holds_table(&a.ty, module, depth + 1),
            Some(TypeDef::Array(a)) => holds_table(&a.element, module, depth + 1),
            _ => false,
        },
        TypeRef::Tagged(_, inner) => holds_table(inner, module, depth),
        TypeRef::Choice(cs) => cs.iter().any(|c| holds_table(c, module, depth)),
        _ => false,
    }
}

fn emit_struct_encode(
    w: &mut IndentWriter,
    s: &StructDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    let type_name = to_pascal_case(&s.name);
    // dCBOR with `std`: other entries, or a table member, aren't in dCBOR's
    // order; the struct is encoded to a buffer, sorted there and written
    // (dgtlrift/cddlc#506). The body is `cddlc_encode_entries`.
    let sorted = opts.dcbor
        && !opts.no_std
        && !opts.is_json()
        && s.encoding == cddlc_ir::StructEncoding::Map
        && (s.rest.is_some()
            || !s.more_rests.is_empty()
            || s.fields.iter().any(|f| holds_table(&f.ty, module, 0)));
    if sorted {
        w.line(&format!("impl<CddlcC> Encode<CddlcC> for {type_name} {{"));
        w.indent();
        w.line("fn encode<CddlcW: Write>(&self, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {");
        w.indent();
        w.line("#[allow(unexpected_cfgs)]");
        w.line("#[cfg(not(feature = \"no-std\"))]");
        w.line("{");
        w.indent();
        w.line("let mut buf = std::vec::Vec::new();");
        w.line("self.cddlc_encode_entries(&mut Encoder::new(&mut buf), ctx)");
        w.line(
            "    .map_err(|err| EncodeError::message(std::string::ToString::to_string(&err)))?;",
        );
        w.line("dcbor_sort(&mut buf);");
        w.line("e.writer_mut().write_all(&buf).map_err(EncodeError::write)?;");
        w.line("Ok(())");
        w.dedent();
        w.line("}");
        w.line("#[allow(unexpected_cfgs)]");
        w.line("#[cfg(feature = \"no-std\")]");
        w.line("self.cddlc_encode_entries(e, ctx)");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        w.blank();
        w.line("#[allow(unused_variables)]");
        w.line(&format!("impl {type_name} {{"));
        w.indent();
        w.line("fn cddlc_encode_entries<CddlcC, CddlcW: Write>(&self, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {");
    } else {
        w.line("#[allow(unused_variables)]");
        w.line(&format!("impl<CddlcC> Encode<CddlcC> for {} {{", type_name));
        w.indent();
        w.line("fn encode<CddlcW: Write>(&self, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {");
    }
    w.indent();

    // Emit CBOR tag if present
    if let Some(tag) = s.tagged {
        w.line(&format!("e.tag(minicbor::data::Tag::new({}))?;", tag.0));
    }

    if s.encoding == cddlc_ir::StructEncoding::Array {
        emit_record_encode(w, s, opts, module);
        w.line("Ok(())");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        return;
    }

    // Compute map length: required count is static; add 1 per present optional field
    let req_count = s
        .fields
        .iter()
        .filter(|f| !matches!(f.occurrence, Occurrence::Optional))
        .count();
    let has_optional = s
        .fields
        .iter()
        .any(|f| matches!(f.occurrence, Occurrence::Optional));

    let rest_len: String = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| format!(" + self.{}.len() as u64", field_ident(&r.name)))
        .collect();
    if !has_optional {
        w.line(&format!("e.map({}u64{rest_len})?;", req_count));
    } else {
        let mut len_expr = format!("{}u64", req_count);
        for f in s
            .fields
            .iter()
            .filter(|f| matches!(f.occurrence, Occurrence::Optional))
        {
            let fname = field_ident(&f.name);
            len_expr.push_str(&format!(
                " + if self.{fname}.is_some() {{ 1 }} else {{ 0 }}"
            ));
        }
        w.line(&format!("e.map({}{rest_len})?;", len_expr));
    }

    // Emit fields — sorted if dCBOR
    let fields: Vec<_> = if opts.dcbor {
        let mut fs: Vec<_> = s.fields.iter().collect();
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
        fs
    } else {
        s.fields.iter().collect()
    };

    for f in &fields {
        let field_access = format!("self.{}", field_ident(&f.name));
        if matches!(f.occurrence, Occurrence::Optional) {
            // Only emit key+value when the option is Some
            w.line(&format!("if let Some(ref v) = {} {{", field_access));
            w.indent();
            w.line(&key_write(&f.key));
            // Use (*v) to deref the `&T` produced by `Some(ref v)`.
            // Primitive encode calls (e.u64, e.f64, …) take T by value;
            // method calls on named types need explicit deref: (*v).encode().
            emit_encode_typeref(w, &f.ty, "(*v)", opts, Some(module));
            w.dedent();
            w.line("}");
        } else {
            w.line(&key_write(&f.key));
            emit_encode_value(w, &f.ty, &field_access, &f.occurrence, opts, Some(module));
        }
    }
    // The other entries, after the named members; each computed member's in
    // turn (dgtlrift/cddlc#136).
    for r in s.rest.iter().chain(&s.more_rests) {
        w.line(&format!(
            "for (k, v) in self.{}.iter() {{",
            field_ident(&r.name)
        ));
        w.indent();
        if cddlc_codegen::rest_keys_are_text(r, module) {
            w.line("e.str(k)?;");
        } else {
            emit_encode_typeref(w, &r.key_ty, "(*k)", opts, Some(module));
        }
        if opts.no_std {
            emit_encode_typeref(w, &r.val_ty, "(*v)", opts, Some(module));
        } else {
            w.line("minicbor::Encode::encode(v, e, ctx)?;");
        }
        w.dedent();
        w.line("}");
    }

    w.line("Ok(())");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// A record's members as an array, in order (RFC 8610 §3.4). Optional members
/// come last: those present are written up to the first absent one, and a
/// present one after it can't be placed, so encoding fails.
fn emit_record_encode(
    w: &mut IndentWriter,
    s: &StructDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    // A record matched by type: every member's items go inline, in order,
    // and decoding works out which are whose (dgtlrift/cddlc#134).
    if cddlc_codegen::record_backtracks(s) {
        emit_record_encode_matched(w, s, opts, module);
        return;
    }
    // A repeated member's items go inline, where it stands; every other
    // member is required (dgtlrift/cddlc#134).
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        let rf = &s.fields[ri];
        let fixed = s.fields.len() - 1;
        let rname = field_ident(&rf.name);
        w.line(&format!("let n = self.{rname}.len() as u64;"));
        emit_repeat_check(w, s, rf, "n", "EncodeError");
        w.line(&format!("e.array({fixed}u64 + n)?;"));
        for f in &s.fields {
            let access = format!("self.{}", field_ident(&f.name));
            if f.occurrence.is_repeated() {
                w.line(&format!("for v in {access}.iter() {{"));
                w.indent();
                emit_encode_typeref(w, &f.ty, "(*v)", opts, Some(module));
                w.dedent();
                w.line("}");
            } else {
                emit_encode_value(w, &f.ty, &access, &f.occurrence, opts, Some(module));
            }
        }
        return;
    }
    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    let optional: Vec<_> = s
        .fields
        .iter()
        .filter(|f| !f.occurrence.is_required())
        .collect();
    if optional.is_empty() {
        w.line(&format!("e.array({required}u64)?;"));
    } else {
        w.line(&format!("let mut len = {required}u64;"));
        w.line("let mut gap = false;");
        for f in &optional {
            let fname = field_ident(&f.name);
            w.line(&format!("if self.{fname}.is_some() {{"));
            w.indent();
            w.line(&format!(
                "if gap {{ return Err(EncodeError::message(\"{}: '{}' is set but an optional member before it isn't\")); }}",
                s.name, f.name
            ));
            w.line("len += 1;");
            w.dedent();
            w.line("} else { gap = true; }");
        }
        w.line("let _ = gap;");
        w.line("e.array(len)?;");
    }
    for f in &s.fields {
        let access = format!("self.{}", field_ident(&f.name));
        if f.occurrence.is_required() {
            emit_encode_value(w, &f.ty, &access, &f.occurrence, opts, Some(module));
        } else {
            w.line(&format!("if let Some(ref v) = {access} {{"));
            w.indent();
            emit_encode_typeref(w, &f.ty, "(*v)", opts, Some(module));
            w.dedent();
            w.line("}");
        }
    }
}

/// A record matched by type (dgtlrift/cddlc#134): the members' items, in
/// order, each repeated member's inline.
fn emit_record_encode_matched(
    w: &mut IndentWriter,
    s: &StructDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    w.line(&format!("let mut len = {required}u64;"));
    for f in &s.fields {
        let fname = field_ident(&f.name);
        if f.occurrence.is_repeated() {
            w.line("{");
            w.indent();
            w.line(&format!("let n = self.{fname}.len() as u64;"));
            emit_repeat_check(w, s, f, "n", "EncodeError");
            w.line("len += n;");
            w.dedent();
            w.line("}");
        } else if !f.occurrence.is_required() {
            w.line(&format!("if self.{fname}.is_some() {{ len += 1; }}"));
        }
    }
    w.line("e.array(len)?;");
    for f in &s.fields {
        let access = format!("self.{}", field_ident(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!("for v in {access}.iter() {{"));
            w.indent();
            emit_encode_typeref(w, &f.ty, "(*v)", opts, Some(module));
            w.dedent();
            w.line("}");
        } else if f.occurrence.is_required() {
            emit_encode_value(w, &f.ty, &access, &f.occurrence, opts, Some(module));
        } else {
            w.line(&format!("if let Some(ref v) = {access} {{"));
            w.indent();
            emit_encode_typeref(w, &f.ty, "(*v)", opts, Some(module));
            w.dedent();
            w.line("}");
        }
    }
}

/// Fails unless a repeated member's item count, `n`, is within its bounds.
fn emit_repeat_check(w: &mut IndentWriter, s: &StructDef, f: &FieldDef, n: &str, err: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(&f.occurrence);
    if min > 0 {
        w.line(&format!(
            "if {n} < {min} {{ return Err({err}::message(\"{}: '{}' needs at least {min} items\")); }}",
            s.name, f.name
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if {n} > {max} {{ return Err({err}::message(\"{}: '{}' has more than {max} items\")); }}",
            s.name, f.name
        ));
    }
}

/// Reads a record: an array of the members' values, in order; optional
/// members at the end may be left off.
fn emit_record_decode(
    w: &mut IndentWriter,
    s: &StructDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_decode_matched(w, s, opts, module);
        return;
    }
    w.line("let len = d.array()?;");
    w.line("let mut i = 0u64;");
    w.line("fn more(d: &mut Decoder<'_>, len: Option<u64>, i: u64) -> Result<bool, DecodeError> {");
    w.indent();
    w.line(
        "Ok(match len { Some(n) => i < n, None => d.datatype()? != minicbor::data::Type::Break })",
    );
    w.dedent();
    w.line("}");
    // One optional member before required ones: the item count says whether
    // it's there, so count the items (on a copy, for an indefinite length).
    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();
    let before = cddlc_codegen::record_optionals_before(s);
    let middle = before.is_some();
    // A repeated member holds the items the other members leave
    // (dgtlrift/cddlc#134).
    let repeated = cddlc_codegen::record_repeated(s);
    // The item count past which each optional member is present.
    let threshold = |f: &FieldDef| -> usize {
        let i = s.fields.iter().position(|x| x.name == f.name).unwrap_or(0);
        required + before.as_ref().map_or(0, |b| b[i])
    };
    if middle || repeated.is_some() {
        w.line("let count = match len {");
        w.indent();
        w.line("Some(n) => n,");
        w.line("None => { let mut p = d.clone(); let mut c = 0u64; while p.datatype()? != minicbor::data::Type::Break { p.skip()?; c += 1; } c }");
        w.dedent();
        w.line("};");
    }
    if let Some(ri) = repeated {
        w.line(&format!(
            "let reps = count.checked_sub({required}).ok_or_else(|| DecodeError::message(\"{}: too few items\").at(_cddlc_p0))?;",
            s.name
        ));
        emit_repeat_check(w, s, &s.fields[ri], "reps", "DecodeError");
    }
    for f in &s.fields {
        let local = field_local(&f.name);
        let decode_expr = decode_expr_for_in_module(&f.ty, opts, Some(module));
        if f.occurrence.is_repeated() {
            let heapless = opts.no_std;
            w.line(&format!(
                "let mut {local} = {}::new();",
                if heapless { "heapless::Vec" } else { "Vec" }
            ));
            w.line("for _ in 0..reps {");
            w.indent();
            w.line(&format!(
                "let _cddlc_pv = d.position(); let val = {decode_expr};"
            ));
            emit_field_validation(
                w,
                &f.constraints,
                &checked_value(&f.ty, "val", Some(module)),
                &f.name,
            );
            if heapless {
                w.line(&format!(
                    "{local}.push(val).map_err(|_| DecodeError::message(\"{}: '{}' has more items than its capacity\"))?;",
                    s.name, f.name
                ));
            } else {
                w.line(&format!("{local}.push(val);"));
            }
            w.line("i += 1;");
            w.dedent();
            w.line("}");
        } else if f.occurrence.is_required() {
            w.line("if !more(d, len, i)? {");
            w.indent();
            w.line(&format!(
                "return Err(DecodeError::message(\"{}: missing item '{}'\").at(_cddlc_p0));",
                s.name, f.name
            ));
            w.dedent();
            w.line("}");
            w.line(&format!(
                "let {local} = {{ let _cddlc_pv = d.position(); let val = {decode_expr};"
            ));
            w.indent();
            emit_field_validation(
                w,
                &f.constraints,
                &checked_value(&f.ty, "val", Some(module)),
                &f.name,
            );
            w.line("val };");
            w.dedent();
            w.line("i += 1;");
        } else {
            // An optional member before required ones is present when the
            // array holds every member (dgtlrift/cddlc#134).
            let cond = if middle {
                format!("count > {}", threshold(f))
            } else {
                "more(d, len, i)?".to_owned()
            };
            w.line(&format!("let {local} = if {cond} {{"));
            w.indent();
            w.line(&format!(
                "let _cddlc_pv = d.position(); let val = {decode_expr};"
            ));
            emit_field_validation(
                w,
                &f.constraints,
                &checked_value(&f.ty, "val", Some(module)),
                &f.name,
            );
            w.line("i += 1;");
            w.line("Some(val)");
            w.dedent();
            w.line("} else { None };");
        }
    }
    w.line("match len {");
    w.indent();
    w.line(&format!(
        "Some(n) if i < n => return Err(DecodeError::message(\"{}: too many items\").at(_cddlc_p0)),",
        s.name
    ));
    w.line("None => {");
    w.indent();
    w.line("if d.datatype()? != minicbor::data::Type::Break {");
    w.indent();
    w.line(&format!(
        "return Err(DecodeError::message(\"{}: too many items\").at(_cddlc_p0));",
        s.name
    ));
    w.dedent();
    w.line("}");
    w.line("d.skip()?;");
    w.dedent();
    w.line("}");
    w.line("_ => {}");
    w.dedent();
    w.line("}");
    w.line("Ok(Self {");
    w.indent();
    for f in &s.fields {
        let local = field_local(&f.name);
        let value = match (is_boxed(&s.name, &f.ty, module), f.occurrence.is_required()) {
            _ if f.occurrence.is_repeated() => local,
            (true, true) => format!("Box::new({local})"),
            (true, false) => format!("{local}.map(Box::new)"),
            (false, _) => local,
        };
        w.line(&format!("{}: {value},", field_ident(&f.name)));
    }
    w.dedent();
    w.line("})");
}

/// The bounds of each member of a record matched by type, as a Rust array
/// literal of `(min, max)` for `cddlc_match`.
fn match_bounds_literal(s: &StructDef) -> String {
    let items: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| match max {
            Some(x) => format!("({min}u64, Some({x}u64))"),
            None => format!("({min}u64, None)"),
        })
        .collect();
    format!("[{}]", items.join(", "))
}

/// Reads a record matched by type (dgtlrift/cddlc#134): `cddlc_match` works
/// out how many items each member takes, trying an item as a member's type on
/// a copy of the decoder, then the items are read in order.
fn emit_record_decode_matched(
    w: &mut IndentWriter,
    s: &StructDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    w.line("let len = d.array()?;");
    w.line("let count = match len {");
    w.indent();
    w.line("Some(n) => n,");
    w.line("None => { let mut p = d.clone(); let mut c = 0u64; while p.datatype()? != minicbor::data::Type::Break { p.skip()?; c += 1; } c }");
    w.dedent();
    w.line("};");
    // Where each item starts: kept, or found by skipping without an allocator.
    if opts.no_std {
        w.line("let item_at = |i: u64| -> Result<usize, DecodeError> { let mut t = d.clone(); for _ in 0..i { t.skip()?; } Ok(t.position()) };");
    } else {
        w.line("let mut cddlc_at: Vec<usize> = Vec::new();");
        w.line("{ let mut p = d.clone(); for _ in 0..count { cddlc_at.push(p.position()); p.skip()?; } }");
        w.line(
            "let item_at = |i: u64| -> Result<usize, DecodeError> { Ok(cddlc_at[i as usize]) };",
        );
    }
    w.line(&format!("let mut counts = [0u64; {}];", s.fields.len()));
    w.line("let matched = {");
    w.indent();
    w.line("let base = d.clone();");
    w.line("let mut fit = |m: usize, i: u64| -> bool {");
    w.indent();
    w.line("let Ok(at) = item_at(i) else { return false };");
    w.line("let mut t = base.clone();");
    w.line("t.set_position(at);");
    w.line("let d = &mut t;");
    w.line("(|| -> Result<(), DecodeError> {");
    w.indent();
    w.line("match m {");
    w.indent();
    for (k, f) in s.fields.iter().enumerate() {
        let decode_expr = decode_expr_for_in_module(&f.ty, opts, Some(module));
        // The item's type, as the member holds it, so a no-std
        // fixed-capacity value knows its capacity.
        let sized = sized_for(&f.constraints, opts);
        let elem = typeref_to_rust(member_alias(&f.ty, module, &sized), &sized);
        w.line(&format!("{k} => {{"));
        w.indent();
        w.line(&format!(
            "let _cddlc_pv = d.position(); let val: {elem} = {decode_expr};"
        ));
        emit_field_validation(
            w,
            &f.constraints,
            &checked_value(&f.ty, "val", Some(module)),
            &f.name,
        );
        w.line("let _ = val;");
        w.dedent();
        w.line("}");
    }
    w.line("_ => {}");
    w.dedent();
    w.line("}");
    w.line("Ok(())");
    w.dedent();
    w.line("})().is_ok()");
    w.dedent();
    w.line("};");
    w.line(&format!(
        "cddlc_match(&{}, count, &mut fit, &mut counts)",
        match_bounds_literal(s)
    ));
    w.dedent();
    w.line("};");
    w.line("if let Err(at) = matched {");
    w.indent();
    w.line("if at >= count {");
    w.indent();
    w.line(&format!(
        "return Err(DecodeError::message(\"{}: too few items\").at(_cddlc_p0));",
        s.name
    ));
    w.dedent();
    w.line("}");
    w.line(&format!(
        "return Err(DecodeError::message(\"{}: an item no member takes\").at(item_at(at)?));",
        s.name
    ));
    w.dedent();
    w.line("}");
    for (k, f) in s.fields.iter().enumerate() {
        let local = field_local(&f.name);
        let decode_expr = decode_expr_for_in_module(&f.ty, opts, Some(module));
        let read = |w: &mut IndentWriter| {
            w.line(&format!(
                "let _cddlc_pv = d.position(); let val = {decode_expr};"
            ));
            emit_field_validation(
                w,
                &f.constraints,
                &checked_value(&f.ty, "val", Some(module)),
                &f.name,
            );
        };
        if f.occurrence.is_repeated() {
            let heapless = opts.no_std;
            w.line(&format!(
                "let mut {local} = {}::new();",
                if heapless { "heapless::Vec" } else { "Vec" }
            ));
            w.line(&format!("for _ in 0..counts[{k}] {{"));
            w.indent();
            read(w);
            if heapless {
                w.line(&format!(
                    "{local}.push(val).map_err(|_| DecodeError::message(\"{}: '{}' has more items than its capacity\"))?;",
                    s.name, f.name
                ));
            } else {
                w.line(&format!("{local}.push(val);"));
            }
            w.dedent();
            w.line("}");
        } else if f.occurrence.is_required() {
            w.line(&format!("let {local} = {{"));
            w.indent();
            read(w);
            w.line("val");
            w.dedent();
            w.line("};");
        } else {
            w.line(&format!("let {local} = if counts[{k}] == 1 {{"));
            w.indent();
            read(w);
            w.line("Some(val)");
            w.dedent();
            w.line("} else { None };");
        }
    }
    w.line("if len.is_none() { d.skip()?; }");
    w.line("Ok(Self {");
    w.indent();
    for f in &s.fields {
        let local = field_local(&f.name);
        let value = match (is_boxed(&s.name, &f.ty, module), f.occurrence.is_required()) {
            _ if f.occurrence.is_repeated() => local,
            (true, true) => format!("Box::new({local})"),
            (true, false) => format!("{local}.map(Box::new)"),
            (false, _) => local,
        };
        w.line(&format!("{}: {value},", field_ident(&f.name)));
    }
    w.dedent();
    w.line("})");
}

/// `cddlc_match`: which items of a record each member takes, when the array's
/// length doesn't say (dgtlrift/cddlc#134). It follows `cddlc_ir::match_record`
/// step for step, without allocating, so no-std builds have it too.
fn emit_match_fn(w: &mut IndentWriter) {
    for l in [
        "/// Which items of a record each member takes, when the array's length",
        "/// doesn't say: in order, greedily, with backtracking, as CDDL matches a",
        "/// group (RFC 8610). `bounds`: each member's `(min, max)` items. `fit(m, i)`:",
        "/// whether item `i` decodes as member `m`. `Err` holds the furthest item no",
        "/// member takes (`n` when there are too few).",
        "#[doc(hidden)]",
        "pub fn cddlc_match(bounds: &[(u64, Option<u64>)], n: u64, fit: &mut dyn FnMut(usize, u64) -> bool, counts: &mut [u64]) -> Result<(), u64> {",
        "    let need: u64 = bounds.iter().map(|b| b.0).sum();",
        "    if n < need { return Err(n); }",
        "    let mut stuck = 0u64;",
        "    if cddlc_match_step(0, 0, bounds, n, fit, counts, &mut stuck) { Ok(()) } else { Err(stuck) }",
        "}",
        "",
        "fn cddlc_match_step(m: usize, i: u64, bounds: &[(u64, Option<u64>)], n: u64, fit: &mut dyn FnMut(usize, u64) -> bool, counts: &mut [u64], stuck: &mut u64) -> bool {",
        "    if m == bounds.len() {",
        "        if i == n { return true; }",
        "        if i > *stuck { *stuck = i; }",
        "        return false;",
        "    }",
        "    let (min, max) = bounds[m];",
        "    let after: u64 = bounds[m + 1..].iter().map(|b| b.0).sum();",
        "    let room = n - i - after;",
        "    let cap = match max { Some(x) if x < room => x, _ => room };",
        "    let mut run = 0u64;",
        "    while run < cap && fit(m, i + run) { run += 1; }",
        "    if run < min {",
        "        if i + run > *stuck { *stuck = i + run; }",
        "        return false;",
        "    }",
        "    let mut k = run;",
        "    loop {",
        "        counts[m] = k;",
        "        if cddlc_match_step(m + 1, i + k, bounds, n, fit, counts, stuck) { return true; }",
        "        if k == min { return false; }",
        "        k -= 1;",
        "    }",
        "}",
    ] {
        if l.is_empty() {
            w.blank();
        } else {
            w.line(l);
        }
    }
    w.blank();
}

/// Whether any record in the module is matched by type (dgtlrift/cddlc#134).
fn module_matches_records(module: &IrModule) -> bool {
    module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if cddlc_codegen::record_backtracks(s)))
}

fn emit_struct_decode(
    w: &mut IndentWriter,
    s: &StructDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    let type_name = to_pascal_case(&s.name);

    w.line("#[allow(unused_variables)]");
    w.line(&format!("impl<'b> Decode<'b, ()> for {} {{", type_name));
    w.indent();
    w.line("fn decode(d: &mut Decoder<'b>, ctx: &mut ()) -> Result<Self, DecodeError> {");
    // Where the item starts: an error about it as a whole is there (dgtlrift/cddlc#164).
    w.line("    let _cddlc_p0 = d.position();");
    w.indent();

    // Tag verification
    if let Some(tag) = s.tagged {
        w.line("let cddlc_pt = d.position(); let t = d.tag()?;");
        w.line(&format!("if t != minicbor::data::Tag::new({}) {{", tag.0));
        w.indent();
        w.line(&format!(
            "return Err(DecodeError::message(\"tag {}\").at(cddlc_pt));",
            tag.0
        ));
        w.dedent();
        w.line("}");
    }

    if s.encoding == cddlc_ir::StructEncoding::Array {
        emit_record_decode(w, s, opts, module);
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        return;
    }

    // Declare Option<T> vars for each field.
    // Optional fields already have their final type (e.g. String), so we don't
    // double-wrap with Option<Option<T>>; other occurrences use field_type_str.
    for f in &s.fields {
        let var_ty = match &f.occurrence {
            Occurrence::Optional if is_boxed(&s.name, &f.ty, module) => {
                format!("Box<{}>", typeref_to_rust(&f.ty, opts))
            }
            Occurrence::Optional => typeref_to_rust(member_alias(&f.ty, module, opts), opts),
            _ => member_type(&s.name, f, opts, module),
        };
        w.line(&format!(
            "let mut {}: Option<{}> = None;",
            field_local(&f.name),
            var_ty
        ));
    }
    if let Some(r) = &s.rest {
        w.line(&format!(
            "let mut rest = {}::new();",
            rest_type(r, opts).split('<').next().unwrap_or_default()
        ));
    }
    for (j, r) in s.more_rests.iter().enumerate() {
        w.line(&format!(
            "let mut rest_{} = {}::new();",
            j + 2,
            rest_type(r, opts).split('<').next().unwrap_or_default()
        ));
    }
    if !s.more_rests.is_empty() {
        w.line(if opts.no_std {
            "let mut cddlc_order = heapless::Vec::new();"
        } else {
            "let mut cddlc_order = Vec::new();"
        });
    }
    w.blank();

    // Decode map entries
    w.line("let len = d.map()?;");
    w.line("let mut i = 0u64;");
    w.line("loop {");
    w.indent();
    w.line("match len { Some(n) if i >= n => break, None if d.datatype()? == minicbor::data::Type::Break => { d.skip()?; break }, _ => {} }");
    w.line("i += 1;");
    // A map with integer keys (`1 => tstr`) reads each key as text or an
    // integer (dgtlrift/cddlc#176); one with only text keys reads text.
    // Other entries with integer keys (COSE's `* label => values`) are read
    // again as their key type from where the key starts (dgtlrift/cddlc#136).
    let rest_typed = s
        .rest
        .as_ref()
        .filter(|r| !cddlc_codegen::rest_keys_are_text(r, module));
    let several = !s.more_rests.is_empty();
    let int_keys = cddlc_codegen::has_int_keys(s)
        || s.rest
            .iter()
            .chain(&s.more_rests)
            .any(|r| !cddlc_codegen::rest_keys_are_text(r, module));
    if rest_typed.is_some() || several {
        w.line("let key_start = d.clone();");
    }
    if int_keys {
        // With several computed members, an entry they take is read again as
        // their key type: the key read here may go unused.
        if several {
            w.line("#[allow(dead_code)]");
        }
        w.line("enum CddlcKey<'k> { Text(&'k str), Int(i128) }");
        w.line("let key = match d.datatype()? {");
        w.line("    minicbor::data::Type::String => CddlcKey::Text(d.str()?),");
        w.line("    _ => CddlcKey::Int(i128::from(d.int()?)),");
        w.line("};");
    } else {
        w.line("let key = d.str()?;");
    }
    w.line("match key {");
    w.indent();

    for f in &s.fields {
        let local = field_local(&f.name);
        let pattern = match (&f.key, int_keys) {
            (FieldKey::Text(t), false) => format!("{:?}", t.as_str()),
            (FieldKey::Text(t), true) => format!("CddlcKey::Text({:?})", t.as_str()),
            (FieldKey::Uint(n), _) => format!("CddlcKey::Int({n})"),
            (FieldKey::Int(n), _) => format!("CddlcKey::Int({n})"),
        };
        w.line(&format!("{pattern} => {{"));
        w.indent();
        let decode_expr = decode_expr_for_in_module(&f.ty, opts, Some(module));
        w.line(&format!(
            "let _cddlc_pv = d.position(); let val = {};",
            decode_expr
        ));

        // Inline validation
        emit_field_validation(
            w,
            &f.constraints,
            &checked_value(&f.ty, "val", Some(module)),
            &f.name,
        );

        if is_boxed(&s.name, &f.ty, module) {
            w.line(&format!("{local} = Some(Box::new(val));"));
        } else {
            w.line(&format!("{local} = Some(val);"));
        }
        w.dedent();
        w.line("}");
    }

    match &s.rest {
        // Several members with computed keys: the first, in schema order,
        // whose key type the key reads as and that has room takes the entry
        // (dgtlrift/cddlc#136).
        Some(_) if several => emit_routed_entry(w, s, module, opts),
        // Other keys with integer keys: read the key again as its type.
        Some(r) if rest_typed.is_some() => {
            w.line("_ => {");
            w.indent();
            w.line("let mut kd = key_start;");
            w.line(&format!(
                "let k = {};",
                decode_expr_for_in_module(&r.key_ty, opts, Some(module))
                    .replace("(d,", "(&mut kd,")
                    .replace("d.", "kd.")
            ));
            if opts.no_std {
                w.line(&format!(
                    "let _cddlc_pv = d.position(); let val = {};",
                    decode_expr_for_in_module(&r.val_ty, opts, Some(module))
                ));
                w.line("rest.insert(k, val).map_err(|_| DecodeError::message(\"map larger than its capacity\"))?;");
            } else {
                w.line("rest.insert(k, d.decode()?);");
            }
            w.dedent();
            w.line("}");
        }
        // Other keys are the map's other entries.
        Some(r) if opts.no_std => {
            w.line(if int_keys {
                "CddlcKey::Text(key) => {"
            } else {
                "_ => {"
            });
            w.indent();
            w.line(&format!(
                "let _cddlc_pv = d.position(); let val = {};",
                decode_expr_for_in_module(&r.val_ty, opts, Some(module))
            ));
            w.line("rest.insert(cddlc_text(key)?, val).map_err(|_| DecodeError::message(\"map larger than its capacity\"))?;");
            w.dedent();
            w.line("}");
            if int_keys {
                w.line(&format!(
                    "_ => {{ return Err(DecodeError::message(\"no other members ({})\").at(d.position())); }}",
                    s.name
                ));
            }
        }
        Some(_) if int_keys => {
            w.line("CddlcKey::Text(key) => { rest.insert(key.to_string(), d.decode()?); }");
            w.line(&format!(
                "_ => {{ return Err(DecodeError::message(\"no other members ({})\").at(d.position())); }}",
                s.name
            ));
        }
        Some(_) => w.line("_ => { rest.insert(key.to_string(), d.decode()?); }"),
        // A map has only the members its schema gives it (RFC 8610 §3.5;
        // dgtlrift/cddlc#102), so a choice of maps decodes to the right one.
        None => w.line(&format!(
            "_ => {{ return Err(DecodeError::message(\"no other members ({})\").at(d.position())); }}",
            s.name
        )),
    }
    w.dedent();
    w.line("}"); // match key
    w.dedent();
    w.line("}"); // loop
    w.blank();
    // Each computed member's fewest entries (dgtlrift/cddlc#136).
    if several {
        for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            let min = cddlc_ir::member_bounds(&r.occurrence).0;
            if min > 0 {
                w.line(&format!(
                    "if ({}.len() as u64) < {min} {{ return Err(DecodeError::message(\"at least {min} entries for '{}' ({})\").at(_cddlc_p0)); }}",
                    rest_local(i),
                    r.name,
                    s.name
                ));
            }
        }
    }

    // Construct result — required fields unwrap, optional fields map
    w.line("Ok(Self {");
    w.indent();
    for f in &s.fields {
        let snake = field_ident(&f.name);
        let local = field_local(&f.name);
        match &f.occurrence {
            Occurrence::Required => {
                w.line(&format!(
                    "{snake}: {local}.ok_or_else(|| DecodeError::message(\"member '{}'\").at(_cddlc_p0))?,",
                    f.name
                ));
            }
            Occurrence::Optional => {
                w.line(&format!("{snake}: {local},"));
            }
            _ => {
                w.line(&format!("{snake}: {local}.unwrap_or_default(),",));
            }
        }
    }
    if let Some(r) = &s.rest {
        w.line(&format!("{}: rest,", field_ident(&r.name)));
    }
    for (j, r) in s.more_rests.iter().enumerate() {
        w.line(&format!("{}: rest_{},", field_ident(&r.name), j + 2));
    }
    if !s.more_rests.is_empty() {
        w.line(&format!(
            "{}: {RUNTIME_MOD}::WireOrder(cddlc_order),",
            wire_order_names(s, module).field
        ));
    }
    w.dedent();
    w.line("})");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

// ── Enum ──────────────────────────────────────────────────────────────────────

/// `, Eq, PartialOrd, Ord` for an enum whose variants hold only ordered
/// primitives (not floats or other types), so it can key a `BTreeMap`
/// (`{ * claim-label => any }`, dgtlrift/cddlc#140); empty otherwise.
fn ord_derives(e: &EnumDef) -> &'static str {
    let ordered = e.variants.iter().all(|v| match &v.ty {
        TypeRef::Primitive(p) => !is_float(p),
        _ => false,
    });
    if ordered {
        ", Eq, PartialOrd, Ord"
    } else {
        ""
    }
}

fn emit_enum(w: &mut IndentWriter, e: &EnumDef, opts: &CodegenOptions, module: &IrModule) {
    emit_doc(w, e.doc.as_deref());
    if e.deprecated {
        w.line("#[deprecated]");
    }

    // Check if first variant is a unit variant (can use #[derive(Default)] + #[default])
    let first_is_unit = e
        .variants
        .first()
        .map(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Null)))
        .unwrap_or(true);

    let ord = ord_derives(e);
    if first_is_unit {
        w.line(&format!("#[derive(Debug, Clone, PartialEq, Default{ord})]"));
    } else {
        w.line(&format!("#[derive(Debug, Clone, PartialEq{ord})]"));
    }
    w.line(&format!("pub enum {} {{", to_pascal_case(&e.name)));
    w.indent();
    for (i, v) in e.variants.iter().enumerate() {
        let vname = to_pascal_case(&v.name);
        if i == 0 && first_is_unit {
            w.line("#[default]");
        }
        match &v.ty {
            TypeRef::Primitive(Primitive::Null) => w.line(&format!("{vname},")),
            TypeRef::Primitive(p) => {
                let rt = rust_primitive(p, opts);
                w.line(&format!("{vname}({rt}),"));
            }
            TypeRef::Named(n) => {
                if is_boxed(&e.name, &v.ty, module) {
                    w.line(&format!("{vname}(Box<{}>),", to_pascal_case(n)));
                } else {
                    w.line(&format!("{vname}({}),", to_pascal_case(n)));
                }
            }
            _ => w.line(&format!("{vname},")),
        }
    }
    w.dedent();
    w.line("}");

    // If first variant holds data, emit Default manually
    if !first_is_unit {
        if let Some(v) = default_variant(e, module) {
            let type_name = to_pascal_case(&e.name);
            let vname = to_pascal_case(&v.name);
            w.blank();
            w.line(&format!("impl Default for {type_name} {{"));
            w.indent();
            w.line("fn default() -> Self {");
            w.indent();
            let default_inner = match &v.ty {
                TypeRef::Primitive(Primitive::Uint) => {
                    // For literal integer variants ("Variant1" etc.), store the literal value
                    v.name
                        .as_str()
                        .strip_prefix("Variant")
                        .and_then(|s| s.parse::<u64>().ok())
                        .map(|n| format!("{n}u64"))
                        .unwrap_or_else(|| "0u64".into())
                }
                TypeRef::Primitive(Primitive::Int) => v
                    .name
                    .as_str()
                    .strip_prefix("Variant")
                    .and_then(|s| s.parse::<i64>().ok())
                    .map(|n| format!("{n}i64"))
                    .unwrap_or_else(|| int_variant_value(v)),
                TypeRef::Primitive(Primitive::Bool) => "false".into(),
                TypeRef::Primitive(
                    Primitive::Float | Primitive::Float32 | Primitive::Float64 | Primitive::Float16,
                ) => "0.0".into(),
                TypeRef::Primitive(Primitive::Tstr) => {
                    let lit = variant_str(v);
                    if opts.no_std {
                        no_std_text(&format!("{lit:?}"))
                    } else {
                        format!("{lit:?}.to_string()")
                    }
                }
                TypeRef::Primitive(Primitive::Bstr | Primitive::Any) => "Default::default()".into(),
                // A recursive variant holds its value in a `Box`.
                TypeRef::Named(n) if is_boxed(&e.name, &v.ty, module) => {
                    format!("Box::new({}::default())", to_pascal_case(n))
                }
                TypeRef::Named(n) => format!("{}::default()", to_pascal_case(n)),
                _ => "Default::default()".into(),
            };
            if matches!(v.ty, TypeRef::Primitive(Primitive::Null)) {
                // A `nil` variant has no value.
                w.line(&format!("{type_name}::{vname}"));
            } else {
                w.line(&format!("{type_name}::{vname}({default_inner})"));
            }
            w.dedent();
            w.line("}");
            w.dedent();
            w.line("}");
        }
    }

    w.blank();
    emit_enum_encode(w, e, opts, module);
    w.blank();
    emit_enum_decode(w, e, opts, module);
}

fn emit_enum_encode(w: &mut IndentWriter, e: &EnumDef, opts: &CodegenOptions, module: &IrModule) {
    let type_name = to_pascal_case(&e.name);
    w.line("#[allow(unused_variables)]");
    w.line(&format!("impl<CddlcC> Encode<CddlcC> for {} {{", type_name));
    w.indent();
    w.line("fn encode<CddlcW: Write>(&self, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {");
    w.indent();

    if let Some(tag) = e.tagged {
        w.line(&format!("e.tag(minicbor::data::Tag::new({}))?;", tag.0));
    }

    w.line("match self {");
    w.indent();
    for v in &e.variants {
        let vname = to_pascal_case(&v.name);
        let type_vname = to_pascal_case(&e.name);
        match &v.ty {
            TypeRef::Primitive(Primitive::Null) => {
                w.line(&format!("{}::{} => {{ e.null()?; }}", type_vname, vname));
            }
            // `heapless::String` / `heapless::Vec<u8, N>` (`--no-std`) have the
            // same `as_str` / `as_slice` as `String` / `Vec<u8>`.
            TypeRef::Primitive(Primitive::Tstr) => {
                w.line(&format!(
                    "{}::{}(s) => {{ e.str(s.as_str())?; }}",
                    type_vname, vname
                ));
            }
            TypeRef::Primitive(Primitive::Bstr) => {
                w.line(&format!(
                    "{}::{}(b) => {{ e.bytes(b.as_slice())?; }}",
                    type_vname, vname
                ));
            }
            // The encoded item, written back unchanged (dgtlrift/cddlc#178).
            TypeRef::Primitive(Primitive::Any) => {
                w.line(&format!(
                    "{}::{}(x) => {{ e.encode(x)?; }}",
                    type_vname, vname
                ));
            }
            TypeRef::Primitive(Primitive::Undefined) => {
                w.line(&format!(
                    "{}::{}(_) => {{ e.undefined()?; }}",
                    type_vname, vname
                ));
            }
            TypeRef::Primitive(Primitive::Bool) => {
                w.line(&format!(
                    "{}::{}(b) => {{ e.bool(*b)?; }}",
                    type_vname, vname
                ));
            }
            TypeRef::Primitive(Primitive::Uint) => {
                // For literal integer variants ("Variant1" etc.), always encode the literal
                if let Some(lit) = v
                    .name
                    .as_str()
                    .strip_prefix("Variant")
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    w.line(&format!(
                        "{}::{}(_) => {{ e.u64({lit}u64)?; }}",
                        type_vname, vname
                    ));
                } else {
                    w.line(&format!(
                        "{}::{}(n) => {{ e.u64(*n)?; }}",
                        type_vname, vname
                    ));
                }
            }
            TypeRef::Primitive(Primitive::Int) => {
                if let Some(lit) = v
                    .name
                    .as_str()
                    .strip_prefix("Variant")
                    .and_then(|s| s.parse::<i64>().ok())
                {
                    w.line(&format!(
                        "{}::{}(_) => {{ e.i64({lit}i64)?; }}",
                        type_vname, vname
                    ));
                } else {
                    w.line(&format!(
                        "{}::{}(n) => {{ e.i64(*n as i64)?; }}",
                        type_vname, vname
                    ));
                }
            }
            TypeRef::Primitive(p) if is_integer(p) => {
                w.line(&format!(
                    "{}::{}(n) => {{ e.i64(*n as i64)?; }}",
                    type_vname, vname
                ));
            }
            TypeRef::Primitive(p) if is_float(p) => {
                w.line(&format!(
                    "{}::{}(f) => {{ e.f64(*f as f64)?; }}",
                    type_vname, vname
                ));
            }
            // With `--no-std`, an array or table variant has its own encoder.
            TypeRef::Named(n) if has_codec_fns(n, Some(module), opts) => {
                w.line(&format!(
                    "{}::{}(inner) => {{ encode_{}(inner, e, ctx)?; }}",
                    type_vname,
                    vname,
                    to_snake_case(n)
                ));
            }
            TypeRef::Named(_) => {
                w.line(&format!(
                    "{}::{}(inner) => {{ inner.encode(e, ctx)?; }}",
                    type_vname, vname
                ));
            }
            _ => {
                w.line(&format!("{}::{} => {{ e.null()?; }}", type_vname, vname));
            }
        }
    }
    w.dedent();
    w.line("}");
    w.line("Ok(())");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

fn emit_enum_decode(w: &mut IndentWriter, e: &EnumDef, opts: &CodegenOptions, module: &IrModule) {
    let type_name = to_pascal_case(&e.name);
    w.line("#[allow(unused_variables)]");
    w.line(&format!("impl<'b> Decode<'b, ()> for {} {{", type_name));
    w.indent();
    w.line("fn decode(d: &mut Decoder<'b>, ctx: &mut ()) -> Result<Self, DecodeError> {");
    // Where the item starts: an error about it as a whole is there (dgtlrift/cddlc#164).
    w.line("    let _cddlc_p0 = d.position();");
    w.indent();

    if let Some(tag) = e.tagged {
        w.line("let cddlc_pt = d.position(); let t = d.tag()?;");
        w.line(&format!("if t != minicbor::data::Tag::new({}) {{", tag.0));
        w.indent();
        w.line(&format!(
            "return Err(DecodeError::message(\"tag {}\").at(cddlc_pt));",
            tag.0
        ));
        w.dedent();
        w.line("}");
    }

    // Peek at the CBOR type to decide which variant
    w.line("match d.datatype()? {");
    w.indent();

    // Group variants by their expected CBOR type
    let mut has_str = false;
    let mut has_bool = false;
    let mut has_int = false;
    let mut has_map = false;

    for v in &e.variants {
        match &v.ty {
            TypeRef::Primitive(Primitive::Tstr) => has_str = true,
            TypeRef::Primitive(Primitive::Bool) => has_bool = true,
            TypeRef::Primitive(p) if is_integer(p) => has_int = true,
            TypeRef::Named(_) => has_map = true,
            _ => {}
        }
    }

    let enum_name = to_pascal_case(&e.name);

    if has_str {
        w.line("minicbor::data::Type::String => {");
        w.indent();
        emit_earlier_named_probes(w, e, &|p| *p == Primitive::Tstr, module, opts);
        w.line("let s = d.str()?;");
        w.line("match s {");
        w.indent();
        let val: &str = if opts.no_std {
            "cddlc_text(s)?"
        } else {
            "s.to_string()"
        };
        for v in &e.variants {
            if matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr))
                && literal_eq(&v.constraints).is_some()
            {
                let vname = to_pascal_case(&v.name);
                let cddl_str = variant_str(v);
                w.line(&format!(
                    "{:?} => Ok({}::{}({val})),",
                    cddl_str, enum_name, vname
                ));
            }
        }
        // A `tstr` alternative without a literal takes any other text.
        match e.variants.iter().find(|v| {
            matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr))
                && literal_eq(&v.constraints).is_none()
        }) {
            Some(v) => w.line(&format!(
                "_ => Ok({}::{}({val})),",
                enum_name,
                to_pascal_case(&v.name)
            )),
            None => {
                w.line("_ => Err(DecodeError::message(\"one of the alternatives\").at(_cddlc_p0)),")
            }
        }
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }

    if has_int {
        w.line("minicbor::data::Type::U8 | minicbor::data::Type::U16 |");
        w.line("minicbor::data::Type::U32 | minicbor::data::Type::U64 |");
        w.line("minicbor::data::Type::I8 | minicbor::data::Type::I16 |");
        w.line("minicbor::data::Type::I32 | minicbor::data::Type::I64 => {");
        w.indent();
        emit_earlier_named_probes(w, e, &|p| is_integer(p), module, opts);

        // Collect integer variants and check if all are literal (named "VariantN")
        let int_vars: Vec<(&EnumVariant, i64)> = e
            .variants
            .iter()
            .filter(|v| matches!(&v.ty, TypeRef::Primitive(p) if is_integer(p)))
            .filter_map(|v| {
                v.name
                    .as_str()
                    .strip_prefix("Variant")
                    .and_then(|s| s.parse::<i64>().ok())
                    .map(|lit| (v, lit))
            })
            .collect();

        let all_literal = int_vars.len()
            == e.variants
                .iter()
                .filter(|v| matches!(&v.ty, TypeRef::Primitive(p) if is_integer(p)))
                .count();

        if all_literal && !int_vars.is_empty() {
            // Literal integer enum: decode the value and match against each literal
            w.line("let n = d.i64()?;");
            w.line("match n {");
            w.indent();
            for (v, lit) in &int_vars {
                let vname = to_pascal_case(&v.name);
                let inner = match &v.ty {
                    TypeRef::Primitive(Primitive::Uint) => format!("{lit}u64"),
                    _ => format!("{lit}i64"),
                };
                w.line(&format!("{lit} => Ok({}::{}({inner})),", enum_name, vname));
            }
            w.line("_ => Err(DecodeError::message(\"one of the alternatives\").at(_cddlc_p0)),");
            w.dedent();
            w.line("}");
        } else {
            // Non-literal integer variants: decode using the first variant's type
            for v in &e.variants {
                if let TypeRef::Primitive(p) = &v.ty {
                    if is_integer(p) {
                        let vname = to_pascal_case(&v.name);
                        // Within its range: `nint` is `n <= -1`
                        // (dgtlrift/cddlc#136).
                        let range: Vec<String> = v
                            .constraints
                            .iter()
                            .flat_map(|c| match c {
                                Constraint::ValueRangeInt {
                                    min,
                                    max,
                                    inclusive,
                                } => {
                                    let hi = max.map(|h| {
                                        if *inclusive {
                                            format!("n <= {h}")
                                        } else {
                                            format!("n < {h}")
                                        }
                                    });
                                    min.map(|l| format!("n >= {l}"))
                                        .into_iter()
                                        .chain(hi)
                                        .collect()
                                }
                                _ => Vec::new(),
                            })
                            .collect();
                        if range.is_empty() || !matches!(p, Primitive::Int) {
                            w.line(&format!(
                                "Ok({}::{}(d.{}()?))",
                                enum_name,
                                vname,
                                decode_fn_for_primitive(p)
                            ));
                        } else {
                            w.line(&format!("let n = d.{}()?;", decode_fn_for_primitive(p)));
                            w.line(&format!(
                                "if {} {{ Ok({enum_name}::{vname}(n)) }} else {{ Err(DecodeError::message(\"one of the alternatives\").at(_cddlc_p0)) }}",
                                range.join(" && ")
                            ));
                        }
                        break;
                    }
                }
            }
        }
        w.dedent();
        w.line("}");
    }

    if has_bool {
        w.line("minicbor::data::Type::Bool => {");
        w.indent();
        for v in &e.variants {
            if matches!(&v.ty, TypeRef::Primitive(Primitive::Bool)) {
                let vname = to_pascal_case(&v.name);
                w.line(&format!("Ok({}::{}(d.bool()?))", enum_name, vname));
                break;
            }
        }
        w.dedent();
        w.line("}");
    }

    // Byte strings, null, undefined and floats.
    let first = |pred: &dyn Fn(&Primitive) -> bool| {
        e.variants
            .iter()
            .find(|v| matches!(&v.ty, TypeRef::Primitive(p) if pred(p)))
    };
    // An `any` variant takes whatever no other variant does (dgtlrift/cddlc#178).
    let any = first(&|p| *p == Primitive::Any).map(|v| {
        format!(
            "Ok({enum_name}::{}(d.decode::<AnyItem>()?))",
            to_pascal_case(&v.name)
        )
    });
    if let Some(v) = first(&|p| *p == Primitive::Bstr) {
        let val = if opts.no_std {
            "cddlc_bytes(d.bytes()?)?"
        } else {
            "d.bytes()?.to_vec()"
        };
        w.line(&format!(
            "minicbor::data::Type::Bytes => Ok({enum_name}::{}({val})),",
            to_pascal_case(&v.name)
        ));
    }
    if let Some(v) = first(&|p| *p == Primitive::Null) {
        w.line(&format!(
            "minicbor::data::Type::Null => {{ d.skip()?; Ok({enum_name}::{}) }}",
            to_pascal_case(&v.name)
        ));
    }
    if let Some(v) = first(&|p| *p == Primitive::Undefined) {
        w.line(&format!(
            "minicbor::data::Type::Undefined => {{ d.skip()?; Ok({enum_name}::{}(())) }}",
            to_pascal_case(&v.name)
        ));
    }
    if let Some(v) = first(&|p| is_float(p)) {
        let TypeRef::Primitive(p) = &v.ty else {
            unreachable!()
        };
        w.line(&format!(
            "minicbor::data::Type::F16 | minicbor::data::Type::F32 | minicbor::data::Type::F64 => Ok({enum_name}::{}(d.{}()?)),",
            to_pascal_case(&v.name), decode_fn_for_primitive(p)
        ));
    }

    if has_map {
        // Named variants (typically maps): try each in order on a probe decoder and
        // commit the first that decodes, so literal fields discriminate the union.
        w.line("_ => {");
        w.indent();
        // A type or null (`info-list / null`): not null, it's that type, whose
        // own error (at its path) is the error, as in the other languages
        // (dgtlrift/cddlc#318, #164).
        // Only a member's own choice: a named rule (`link = next / null`) is a
        // choice, whose error is at it.
        let or_null = e.variants.len() == 2
            && e.variants
                .iter()
                .any(|v| matches!(v.ty, TypeRef::Primitive(Primitive::Null)))
            && LIFTED.with(|l| l.borrow().contains(e.name.as_str()));
        for v in &e.variants {
            if let TypeRef::Named(n) = &v.ty {
                let vname = to_pascal_case(&v.name);
                if or_null {
                    let call = if has_codec_fns(n, Some(module), opts) {
                        format!("decode_{}(d, ctx)?", to_snake_case(n))
                    } else {
                        format!("<{} as Decode<'b, ()>>::decode(d, ctx)?", to_pascal_case(n))
                    };
                    if is_boxed(&e.name, &v.ty, module) {
                        w.line(&format!(
                            "return Ok({enum_name}::{vname}(Box::new({call})));"
                        ));
                    } else {
                        w.line(&format!("return Ok({enum_name}::{vname}({call}));"));
                    }
                    continue;
                }
                emit_named_probe(w, e, v, n, module, opts);
            }
        }
        match &any {
            Some(x) => w.line(x),
            // The type's decode returned already.
            None if or_null => {}
            None => w.line("Err(DecodeError::message(\"one of the alternatives\").at(_cddlc_p0))"),
        }
        w.dedent();
        w.line("}");
    } else if let Some(x) = &any {
        w.line(&format!("_ => {x},"));
    } else {
        w.line("_ => Err(DecodeError::message(\"one of the alternatives\").at(_cddlc_p0)),");
    }

    w.dedent();
    w.line("}"); // match datatype
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// Tries named variant `v` (of type `n`) of choice `e` on a probe decoder,
/// returning it when it decodes.
fn emit_named_probe(
    w: &mut IndentWriter,
    e: &EnumDef,
    v: &EnumVariant,
    n: &str,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    let enum_name = to_pascal_case(&e.name);
    let vname = to_pascal_case(&v.name);
    w.line("{");
    w.indent();
    w.line("let mut probe = d.clone();");
    if has_codec_fns(n, Some(module), opts) {
        w.line(&format!(
            "if let Ok(inner) = decode_{}(&mut probe, ctx) {{",
            to_snake_case(n)
        ));
    } else {
        w.line(&format!(
            "if let Ok(inner) = <{} as Decode<'b, ()>>::decode(&mut probe, ctx) {{",
            to_pascal_case(n)
        ));
    }
    w.indent();
    w.line("*d = probe;");
    if is_boxed(&e.name, &v.ty, module) {
        w.line(&format!(
            "return Ok({enum_name}::{vname}(Box::new(inner)));"
        ));
    } else {
        w.line(&format!("return Ok({enum_name}::{vname}(inner));"));
    }
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// The named variants of `e` before its first variant that `takes`: an
/// earlier one that takes the item is the one it decodes as (RFC 9393's
/// `$role /= tag-creator ... /= int / text`: 1 is `tag-creator`,
/// dgtlrift/cddlc#444).
fn emit_earlier_named_probes(
    w: &mut IndentWriter,
    e: &EnumDef,
    takes: &dyn Fn(&Primitive) -> bool,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    for v in e
        .variants
        .iter()
        .take_while(|v| !matches!(&v.ty, TypeRef::Primitive(p) if takes(p)))
    {
        if let TypeRef::Named(n) = &v.ty {
            emit_named_probe(w, e, v, n, module, opts);
        }
    }
}

// ── Array ─────────────────────────────────────────────────────────────────────

fn emit_array(w: &mut IndentWriter, a: &ArrayDef, opts: &CodegenOptions, module: &IrModule) {
    emit_doc(w, a.doc.as_deref());
    if a.deprecated {
        w.line("#[deprecated]");
    }

    let type_name = to_pascal_case(&a.name);
    if a.flat {
        emit_flat_array(w, a, opts, module);
        return;
    }
    if opts.no_std {
        emit_array_no_std(w, a, opts, module);
        return;
    }
    // minicbor encodes a `Vec<u8>` element as an array of integers; `ByteVec` is a bstr.
    let heap_inner = |ty: &TypeRef| {
        if is_bstr(ty) {
            "minicbor::bytes::ByteVec".to_owned()
        } else {
            typeref_to_rust(ty, opts)
        }
    };
    // The array is a plain `Vec` alias encoded by minicbor's blanket impls, so a
    // tagged element (`[* #6.1(uint)]`) is wrapped in `minicbor::data::Tagged`,
    // which writes and checks the tag per item (dgtlrift/cddlc#47).
    let (elem_ty, heap_elem_ty) = match &a.element {
        TypeRef::Tagged(tag, inner) => (
            format!(
                "minicbor::data::Tagged<{}, {}>",
                tag.0,
                typeref_to_rust(inner, opts)
            ),
            format!("minicbor::data::Tagged<{}, {}>", tag.0, heap_inner(inner)),
        ),
        other => (typeref_to_rust(other, opts), heap_inner(other)),
    };
    let cap = capacity_value(
        a.occurrence
            .capacity()
            .unwrap_or(&Capacity::Bounded(opts.max_array)),
        opts.max_array,
    );

    // Emit both forms, gated on the no-std feature.
    // #[allow(unexpected_cfgs)] suppresses the lint when this code is
    // include!()'d into a crate that doesn't declare the "no-std" feature.
    w.line("#[allow(unexpected_cfgs)]");
    w.line("#[cfg(not(feature = \"no-std\"))]");
    w.line(&format!("pub type {} = Vec<{}>;", type_name, heap_elem_ty));
    w.line("#[allow(unexpected_cfgs)]");
    w.line("#[cfg(feature = \"no-std\")]");
    w.line(&format!(
        "pub type {} = heapless::Vec<{}, {}>;",
        type_name, elem_ty, cap
    ));
    if counted(&TypeDef::Array(a.clone())) {
        emit_counted_fns(w, &a.name, &a.occurrence, "items");
    }
}

/// `--no-std`: the array is always a fixed-capacity `heapless::Vec`, whatever the
/// crate's features, so it matches the struct fields that hold it. minicbor has no
/// impls for heapless, so `encode_<name>` / `decode_<name>` write and read it
/// element by element; a tagged element is tagged per item (dgtlrift/cddlc#65).
/// A table (`{ * tstr => uint }`): a `BTreeMap`, or with `--no-std` a
/// `heapless::LinearMap` with its own encode/decode functions (dgtlrift/cddlc#82).
fn emit_map(w: &mut IndentWriter, m: &MapDef, opts: &CodegenOptions, module: &IrModule) {
    emit_doc(w, m.doc.as_deref());
    if m.deprecated {
        w.line("#[deprecated]");
    }
    let type_name = to_pascal_case(&m.name);
    let cap = capacity_value(
        m.occurrence
            .capacity()
            .unwrap_or(&Capacity::Bounded(opts.max_array)),
        opts.max_array,
    );
    let plain = |ty: &TypeRef| match ty {
        TypeRef::Tagged(_, inner) => typeref_to_rust(inner, opts),
        other => typeref_to_rust(other, opts),
    };
    if !opts.no_std {
        // minicbor's blanket impls encode the map; a bstr is a `ByteVec` (a
        // `Vec<u8>` is an array of integers) and a tagged item checks its tag.
        let heap = |ty: &TypeRef| match ty {
            TypeRef::Tagged(tag, inner) => format!(
                "minicbor::data::Tagged<{}, {}>",
                tag.0,
                if is_bstr(inner) {
                    "minicbor::bytes::ByteVec".to_owned()
                } else {
                    typeref_to_rust(inner, opts)
                }
            ),
            other if is_bstr(other) => "minicbor::bytes::ByteVec".to_owned(),
            other => typeref_to_rust(other, opts),
        };
        w.line("#[allow(unexpected_cfgs)]");
        w.line("#[cfg(not(feature = \"no-std\"))]");
        w.line(&format!(
            "pub type {type_name} = std::collections::BTreeMap<{}, {}>;",
            heap(&m.key_ty),
            heap(&m.val_ty)
        ));
        w.line("#[allow(unexpected_cfgs)]");
        w.line("#[cfg(feature = \"no-std\")]");
        w.line(&format!(
            "pub type {type_name} = heapless::LinearMap<{}, {}, {cap}>;",
            plain(&m.key_ty),
            plain(&m.val_ty)
        ));
        if counted(&TypeDef::Map(m.clone())) {
            emit_counted_fns(w, &m.name, &m.occurrence, "entries");
        }
        return;
    }

    let snake = to_snake_case(&m.name);
    w.line(&format!(
        "pub type {type_name} = heapless::LinearMap<{}, {}, {cap}>;",
        plain(&m.key_ty),
        plain(&m.val_ty)
    ));
    w.blank();
    w.line(&format!("/// Writes a `{type_name}` as a CBOR map."));
    w.line("#[allow(unused_variables)]");
    w.line(&format!(
        "pub fn encode_{snake}<CddlcC, CddlcW: Write>(val: &{type_name}, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {{"
    ));
    w.indent();
    if let Some(tag) = m.tagged {
        w.line(&format!("e.tag(minicbor::data::Tag::new({}))?;", tag.0));
    }
    w.line("e.map(val.len() as u64)?;");
    w.line("for (key, value) in val.iter() {");
    w.indent();
    emit_encode_typeref(w, &m.key_ty, "(*key)", opts, Some(module));
    emit_encode_typeref(w, &m.val_ty, "(*value)", opts, Some(module));
    w.dedent();
    w.line("}");
    w.line("Ok(())");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a `{type_name}`; fails past its capacity of {cap}."
    ));
    w.line("#[allow(unused_variables)]");
    w.line(&format!(
        "pub fn decode_{snake}(d: &mut Decoder<'_>, ctx: &mut ()) -> Result<{type_name}, DecodeError> {{"
    ));
    w.line("    let _cddlc_p0 = d.position();");
    w.indent();
    if let Some(tag) = m.tagged {
        w.line(&format!("let cddlc_pt = d.position(); if d.tag()? != minicbor::data::Tag::new({0}) {{ return Err(DecodeError::message(\"tag {0}\").at(cddlc_pt)); }}", tag.0));
    }
    w.line("let len = d.map()?;");
    w.line("let mut out = heapless::LinearMap::new();");
    w.line("let mut i = 0u64;");
    w.line("loop {");
    w.indent();
    w.line("match len { Some(n) if i >= n => break, None if d.datatype()? == minicbor::data::Type::Break => { d.skip()?; break }, _ => {} }");
    w.line("i += 1;");
    w.line(&format!(
        "let key = {};",
        decode_expr_for_in_module(&m.key_ty, opts, Some(module))
    ));
    w.line(&format!(
        "let value = {};",
        decode_expr_for_in_module(&m.val_ty, opts, Some(module))
    ));
    w.line("out.insert(key, value).map_err(|_| DecodeError::message(\"map larger than its capacity\"))?;");
    w.dedent();
    w.line("}");
    emit_count_check(w, &m.occurrence, "out.len()", "entries");
    w.line("Ok(out)");
    w.dedent();
    w.line("}");
}

/// An array of a repeated group (`[* (a: uint, b: tstr)]`): a list of its
/// `<name>-entry` records, whose members sit inline in one CBOR array
/// (`[1, "x", 2, "y"]`), so it has its own encode/decode functions
/// (dgtlrift/cddlc#90).
fn emit_flat_array(w: &mut IndentWriter, a: &ArrayDef, opts: &CodegenOptions, module: &IrModule) {
    let type_name = to_pascal_case(&a.name);
    let snake = to_snake_case(&a.name);
    let TypeRef::Named(entry) = &a.element else {
        return;
    };
    let Some(TypeDef::Struct(rec)) = module.get(entry) else {
        return;
    };
    let elem = to_pascal_case(entry);
    let width = rec.fields.len();
    let cap = capacity_value(
        a.occurrence
            .capacity()
            .unwrap_or(&Capacity::Bounded(opts.max_array)),
        opts.max_array,
    );
    if opts.no_std {
        w.line(&format!(
            "pub type {type_name} = heapless::Vec<{elem}, {cap}>;"
        ));
    } else {
        w.line("#[allow(unexpected_cfgs)]");
        w.line("#[cfg(not(feature = \"no-std\"))]");
        w.line(&format!("pub type {type_name} = Vec<{elem}>;"));
        w.line("#[allow(unexpected_cfgs)]");
        w.line("#[cfg(feature = \"no-std\")]");
        w.line(&format!(
            "pub type {type_name} = heapless::Vec<{elem}, {cap}>;"
        ));
    }
    w.blank();
    w.line(&format!(
        "/// Writes a `{type_name}`: each `{elem}`'s {width} members, inline, in one CBOR array."
    ));
    w.line("#[allow(unused_variables)]");
    w.line(&format!(
        "pub fn encode_{snake}<CddlcC, CddlcW: Write>(val: &{type_name}, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {{"
    ));
    w.indent();
    if let Some(tag) = a.tagged {
        w.line(&format!("e.tag(minicbor::data::Tag::new({}))?;", tag.0));
    }
    w.line(&format!("e.array(val.len() as u64 * {width})?;"));
    w.line("for item in val.iter() {");
    w.indent();
    for f in &rec.fields {
        emit_encode_value(
            w,
            &f.ty,
            &format!("item.{}", field_ident(&f.name)),
            &Occurrence::Required,
            opts,
            Some(module),
        );
    }
    w.dedent();
    w.line("}");
    w.line("Ok(())");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a `{type_name}`: groups of {width} items, each one `{elem}`."
    ));
    w.line("#[allow(unused_variables, unused_mut)]");
    w.line(&format!(
        "pub fn decode_{snake}(d: &mut Decoder<'_>, ctx: &mut ()) -> Result<{type_name}, DecodeError> {{"
    ));
    w.line("    let _cddlc_p0 = d.position();");
    w.indent();
    if let Some(tag) = a.tagged {
        w.line(&format!("let cddlc_pt = d.position(); if d.tag()? != minicbor::data::Tag::new({0}) {{ return Err(DecodeError::message(\"tag {0}\").at(cddlc_pt)); }}", tag.0));
    }
    w.line("let len = d.array()?;");
    w.line(&format!(
        "if let Some(n) = len {{ if n % {width} != 0 {{ return Err(DecodeError::message(\"{}: a partial group\").at(_cddlc_p0)); }} }}",
        a.name
    ));
    w.line(&format!("let mut out = {type_name}::new();"));
    w.line("let mut i = 0u64;");
    w.line("loop {");
    w.indent();
    w.line(&format!("match len {{ Some(n) if i >= n / {width} => break, None if d.datatype()? == minicbor::data::Type::Break => {{ d.skip()?; break }}, _ => {{}} }}"));
    w.line("i += 1;");
    let mut names = Vec::new();
    for f in &rec.fields {
        let local = field_local(&f.name);
        w.line(&format!(
            "let {local} = {{ let _cddlc_pv = d.position(); let val = {};",
            decode_expr_for_in_module(&f.ty, opts, Some(module))
        ));
        w.indent();
        emit_field_validation(
            w,
            &f.constraints,
            &checked_value(&f.ty, "val", Some(module)),
            &f.name,
        );
        w.line("val };");
        w.dedent();
        names.push(format!("{}: {local}", field_ident(&f.name)));
    }
    w.line(&format!("let item = {elem} {{ {} }};", names.join(", ")));
    if opts.no_std {
        w.line("out.push(item).map_err(|_| DecodeError::message(\"array longer than its capacity\"))?;");
    } else {
        w.line("#[cfg(not(feature = \"no-std\"))]");
        w.line("out.push(item);");
        w.line("#[cfg(feature = \"no-std\")]");
        w.line("out.push(item).map_err(|_| DecodeError::message(\"array longer than its capacity\"))?;");
    }
    w.dedent();
    w.line("}");
    emit_count_check(w, &a.occurrence, "out.len()", "items");
    w.line("Ok(out)");
    w.dedent();
    w.line("}");
}

fn emit_array_no_std(w: &mut IndentWriter, a: &ArrayDef, opts: &CodegenOptions, module: &IrModule) {
    let type_name = to_pascal_case(&a.name);
    let snake = to_snake_case(&a.name);
    let elem = match &a.element {
        TypeRef::Tagged(_, inner) => typeref_to_rust(inner, opts),
        other => typeref_to_rust(other, opts),
    };
    let cap = capacity_value(
        a.occurrence
            .capacity()
            .unwrap_or(&Capacity::Bounded(opts.max_array)),
        opts.max_array,
    );
    w.line(&format!(
        "pub type {type_name} = heapless::Vec<{elem}, {cap}>;"
    ));
    w.blank();
    w.line(&format!("/// Writes a `{type_name}` as a CBOR array."));
    w.line("#[allow(unused_variables)]");
    w.line(&format!(
        "pub fn encode_{snake}<CddlcC, CddlcW: Write>(val: &{type_name}, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {{"
    ));
    w.indent();
    if let Some(tag) = a.tagged {
        w.line(&format!("e.tag(minicbor::data::Tag::new({}))?;", tag.0));
    }
    w.line("e.array(val.len() as u64)?;");
    w.line("for item in val.iter() {");
    w.indent();
    emit_encode_typeref(w, &a.element, "(*item)", opts, Some(module));
    w.dedent();
    w.line("}");
    w.line("Ok(())");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "/// Reads a `{type_name}`; fails past its capacity of {cap}."
    ));
    w.line("#[allow(unused_variables)]");
    w.line(&format!(
        "pub fn decode_{snake}(d: &mut Decoder<'_>, ctx: &mut ()) -> Result<{type_name}, DecodeError> {{"
    ));
    w.line("    let _cddlc_p0 = d.position();");
    w.indent();
    if let Some(tag) = a.tagged {
        w.line(&format!("let cddlc_pt = d.position(); if d.tag()? != minicbor::data::Tag::new({0}) {{ return Err(DecodeError::message(\"tag {0}\").at(cddlc_pt)); }}", tag.0));
    }
    w.line("let len = d.array()?;");
    w.line("let mut out = heapless::Vec::new();");
    w.line("let mut i = 0u64;");
    w.line("loop {");
    w.indent();
    w.line("match len { Some(n) if i >= n => break, None if d.datatype()? == minicbor::data::Type::Break => { d.skip()?; break }, _ => {} }");
    w.line("i += 1;");
    w.line(&format!(
        "let item = {};",
        decode_expr_for_in_module(&a.element, opts, Some(module))
    ));
    w.line(
        "out.push(item).map_err(|_| DecodeError::message(\"array longer than its capacity\"))?;",
    );
    w.dedent();
    w.line("}");
    emit_count_check(w, &a.occurrence, "out.len()", "items");
    w.line("Ok(out)");
    w.dedent();
    w.line("}");
}

/// A text or byte value of length `n`, for a size-constrained default or test value.
fn sized_value(ty: &TypeRef, n: usize, opts: &CodegenOptions) -> Option<String> {
    match ty {
        TypeRef::Primitive(Primitive::Tstr) if opts.no_std => {
            Some(no_std_text(&format!("{:?}", "a".repeat(n))))
        }
        TypeRef::Primitive(Primitive::Tstr) => Some(format!("{:?}.to_string()", "a".repeat(n))),
        TypeRef::Primitive(Primitive::Bstr) if opts.no_std => {
            Some(no_std_bytes(&format!("&[0u8; {n}]")))
        }
        TypeRef::Primitive(Primitive::Bstr) => Some(format!("vec![0u8; {n}]")),
        _ => None,
    }
}

/// Whether a type is a byte string (`bstr`, possibly tagged).
fn is_bstr(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Primitive(Primitive::Bstr) => true,
        TypeRef::Tagged(_, inner) => is_bstr(inner),
        _ => false,
    }
}

/// `ord_derives` in JSON, where an `any` is a `serde_json::Value`, which
/// isn't ordered (RFC 9594's `extended_scope = #6.<TAG>(scope)`).
fn ord_derives_json(e: &EnumDef) -> &'static str {
    if e.variants
        .iter()
        .any(|v| matches!(v.ty, TypeRef::Primitive(Primitive::Any)))
    {
        ""
    } else {
        ord_derives(e)
    }
}

// ── Alias ─────────────────────────────────────────────────────────────────────

/// `, Eq, PartialOrd, Ord` for a newtype over an ordered primitive (not a
/// float), so it can key a `BTreeMap` (dgtlrift/cddlc#140); empty otherwise.
/// `newtype_ord` in JSON, where an `any` is a `serde_json::Value`, which
/// isn't ordered.
fn newtype_ord_json(ty: &TypeRef) -> &'static str {
    match ty {
        TypeRef::Primitive(Primitive::Any) => "",
        TypeRef::Tagged(_, inner) => newtype_ord_json(inner),
        _ => newtype_ord(ty),
    }
}

fn newtype_ord(ty: &TypeRef) -> &'static str {
    match ty {
        TypeRef::Primitive(p) if !is_float(p) => ", Eq, PartialOrd, Ord",
        TypeRef::Tagged(_, inner) => newtype_ord(inner),
        _ => "",
    }
}

/// A constrained alias's default that meets its constraints: its literal, a
/// value of its minimum size, or its lower bound; `None` when an empty or
/// zero value does.
fn alias_default(a: &AliasDef, opts: &CodegenOptions) -> Option<String> {
    if let Some(v) = float_value(&a.ty, &a.constraints, 0.0) {
        return Some(v);
    }
    // Text its `.regexp` matches, as decoding checks it (RFC 8727's
    // `IDtype`, dgtlrift/cddlc#437): `""` doesn't match most.
    if a.ty == TypeRef::Primitive(Primitive::Tstr) {
        if let Some(t) = cddlc_codegen::regexp_text_sample(&a.constraints) {
            return Some(literal_value_expr(&LiteralValue::Text(t), opts.no_std));
        }
    }
    a.constraints.iter().find_map(|c| match c {
        Constraint::SizeExact(n) | Constraint::SizeRange { min: Some(n), .. } => {
            sized_value(&a.ty, *n, opts)
        }
        Constraint::Eq(lit) => Some(literal_value_expr(lit, opts.no_std)),
        Constraint::ValueRangeUint { min: Some(lo), .. } if *lo > 0 => Some(format!("{}u64", *lo)),
        Constraint::ValueRangeInt { min: Some(lo), .. } if *lo > 0 => Some(format!("{}i64", *lo)),
        // `nint`: its default is -1, the nearest to zero it allows.
        Constraint::ValueRangeInt { max: Some(hi), .. } if *hi < 0 => Some(format!("{}i64", *hi)),
        _ => None,
    })
}

fn emit_alias(w: &mut IndentWriter, a: &AliasDef, opts: &CodegenOptions) {
    let sized = sized_for(&a.constraints, opts);
    let opts = &sized;
    emit_doc(w, a.doc.as_deref());
    if a.deprecated {
        w.line("#[deprecated]");
    }

    let type_name = to_pascal_case(&a.name);

    // If there's a tag, wrap in a newtype struct
    if let Some(tag) = a.tagged {
        let inner_ty = typeref_to_rust(&a.ty, opts);
        // Its default is the value it's pinned to, if any (RFC 9277's
        // `#6.55801(#6.1668547250('BOR'))`, dgtlrift/cddlc#142).
        match alias_default(a, opts) {
            Some(default_val) => {
                w.line(&format!(
                    "#[derive(Debug, Clone, PartialEq{})]",
                    newtype_ord(&a.ty)
                ));
                w.line(&format!("pub struct {}(pub {});", type_name, inner_ty));
                w.blank();
                w.line(&format!("impl Default for {type_name} {{"));
                w.line(&format!(
                    "    fn default() -> Self {{ {type_name}({default_val}) }}"
                ));
                w.line("}");
            }
            None => {
                w.line(&format!(
                    "#[derive(Debug, Clone, PartialEq, Default{})]",
                    newtype_ord(&a.ty)
                ));
                w.line(&format!("pub struct {}(pub {});", type_name, inner_ty));
            }
        }
        w.blank();
        emit_tagged_newtype_encode(w, &type_name, tag, &a.ty, opts);
        w.blank();
        emit_tagged_newtype_decode(w, &type_name, tag, &a.ty, &a.constraints, opts);
    } else if a.constraints.is_empty() {
        // Simple type alias. minicbor encodes a `Vec<u8>` as an array of
        // integers; a bstr alias is a `ByteVec`, which it encodes as a bstr.
        let inner_ty = if is_bstr(&a.ty) && !opts.no_std && !opts.is_json() {
            "minicbor::bytes::ByteVec".to_owned()
        } else {
            typeref_to_rust(&a.ty, opts)
        };
        w.line(&format!("pub type {} = {};", type_name, inner_ty));
    } else {
        // Constrained alias — newtype with validation
        let inner_ty = typeref_to_rust(&a.ty, opts);

        // For size-constrained string/bytes aliases, derive Default would create
        // an empty value that fails constraint validation. Generate a custom Default
        // that satisfies the constraint instead.
        // So would a value pinned to a literal, or one with a lower bound
        // (`40 .plus 2`, `uint .within (1..5)`; dgtlrift/cddlc#86).
        let size_default = alias_default(a, opts);

        if let Some(default_val) = size_default {
            w.line(&format!(
                "#[derive(Debug, Clone, PartialEq{})]",
                newtype_ord(&a.ty)
            ));
            w.line(&format!("pub struct {}(pub {});", type_name, inner_ty));
            w.blank();
            w.line(&format!("impl Default for {} {{", type_name));
            w.indent();
            w.line("fn default() -> Self {");
            w.indent();
            w.line(&format!("{}({})", type_name, default_val));
            w.dedent();
            w.line("}");
            w.dedent();
            w.line("}");
        } else {
            w.line(&format!(
                "#[derive(Debug, Clone, PartialEq, Default{})]",
                newtype_ord(&a.ty)
            ));
            w.line(&format!("pub struct {}(pub {});", type_name, inner_ty));
        }
        w.blank();
        emit_constrained_newtype_encode(w, &type_name, &a.ty, opts);
        w.blank();
        emit_constrained_newtype_decode(w, &type_name, &a.ty, &a.constraints, opts);
    }
}

// ── Tagged newtype impl ───────────────────────────────────────────────────────

fn emit_tagged_newtype_encode(
    w: &mut IndentWriter,
    type_name: &str,
    tag: CborTag,
    inner: &TypeRef,
    opts: &CodegenOptions,
) {
    w.line("#[allow(unused_variables)]");
    w.line(&format!("impl<CddlcC> Encode<CddlcC> for {} {{", type_name));
    w.indent();
    w.line("fn encode<CddlcW: Write>(&self, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {");
    w.indent();
    w.line(&format!("e.tag(minicbor::data::Tag::new({}))?;", tag.0));
    emit_encode_value(w, inner, "self.0", &Occurrence::Required, opts, None);
    w.line("Ok(())");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

fn emit_tagged_newtype_decode(
    w: &mut IndentWriter,
    type_name: &str,
    tag: CborTag,
    inner: &TypeRef,
    constraints: &[Constraint],
    opts: &CodegenOptions,
) {
    w.line("#[allow(unused_variables)]");
    w.line(&format!("impl<'b> Decode<'b, ()> for {} {{", type_name));
    w.indent();
    w.line("fn decode(d: &mut Decoder<'b>, ctx: &mut ()) -> Result<Self, DecodeError> {");
    // Where the item starts: an error about it as a whole is there (dgtlrift/cddlc#164).
    w.line("    let _cddlc_p0 = d.position();");
    w.indent();
    w.line("let cddlc_pt = d.position(); let t = d.tag()?;");
    w.line(&format!("if t != minicbor::data::Tag::new({}) {{", tag.0));
    w.indent();
    w.line(&format!(
        "return Err(DecodeError::message(\"tag {}\").at(cddlc_pt));",
        tag.0
    ));
    w.dedent();
    w.line("}");
    let decode_expr = decode_expr_for(inner, opts);
    w.line(&format!(
        "let _cddlc_pv = d.position(); let val = {};",
        decode_expr
    ));
    emit_field_validation(w, constraints, "val", type_name);
    w.line("Ok(Self(val))");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

fn emit_constrained_newtype_encode(
    w: &mut IndentWriter,
    type_name: &str,
    inner: &TypeRef,
    opts: &CodegenOptions,
) {
    w.line("#[allow(unused_variables)]");
    w.line(&format!("impl<CddlcC> Encode<CddlcC> for {} {{", type_name));
    w.indent();
    w.line("fn encode<CddlcW: Write>(&self, e: &mut Encoder<CddlcW>, ctx: &mut CddlcC) -> Result<(), EncodeError<CddlcW::Error>> {");
    w.indent();
    emit_encode_value(w, inner, "self.0", &Occurrence::Required, opts, None);
    w.line("Ok(())");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

fn emit_constrained_newtype_decode(
    w: &mut IndentWriter,
    type_name: &str,
    inner: &TypeRef,
    constraints: &[Constraint],
    opts: &CodegenOptions,
) {
    w.line("#[allow(unused_variables)]");
    w.line(&format!("impl<'b> Decode<'b, ()> for {} {{", type_name));
    w.indent();
    w.line("fn decode(d: &mut Decoder<'b>, ctx: &mut ()) -> Result<Self, DecodeError> {");
    // Where the item starts: an error about it as a whole is there (dgtlrift/cddlc#164).
    w.line("    let _cddlc_p0 = d.position();");
    w.indent();
    let decode_expr = decode_expr_for(inner, opts);
    w.line(&format!(
        "let _cddlc_pv = d.position(); let val = {};",
        decode_expr
    ));
    emit_field_validation(w, constraints, "val", type_name);
    w.line("Ok(Self(val))");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

// ── Encode helpers ────────────────────────────────────────────────────────────

fn emit_encode_value(
    w: &mut IndentWriter,
    ty: &TypeRef,
    expr: &str,
    occ: &Occurrence,
    opts: &CodegenOptions,
    module: Option<&IrModule>,
) {
    match occ {
        Occurrence::Optional => {
            w.line(&format!("if let Some(ref v) = {expr} {{"));
            w.indent();
            emit_encode_typeref(w, ty, "(*v)", opts, module);
            w.dedent();
            w.line("} else { e.null()?; }");
        }
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            w.line(&format!("e.array({expr}.len() as u64)?;"));
            w.line(&format!("for item in {expr}.iter() {{"));
            w.indent();
            emit_encode_typeref(w, ty, "item", opts, module);
            w.dedent();
            w.line("}");
        }
        Occurrence::Required => {
            emit_encode_typeref(w, ty, expr, opts, module);
        }
    }
}

fn emit_encode_typeref(
    w: &mut IndentWriter,
    ty: &TypeRef,
    expr: &str,
    opts: &CodegenOptions,
    module: Option<&IrModule>,
) {
    match plain_alias(ty, module) {
        TypeRef::Primitive(p) => {
            let enc = encode_call_for_primitive(p, expr);
            w.line(&format!("{enc}?;"));
        }
        // minicbor can't encode a `heapless::Vec` (`--no-std`): the array's own function does.
        TypeRef::Named(n) if has_codec_fns(n, module, opts) => {
            w.line(&format!("encode_{}(&{expr}, e, ctx)?;", to_snake_case(n)));
        }
        TypeRef::Named(_) => {
            w.line(&format!("{expr}.encode(e, ctx)?;"));
        }
        TypeRef::Tagged(tag, inner) => {
            // A tagged member (`stamp: #6.1(uint)`) is written as tag + value,
            // like a tagged type (dgtlrift/cddlc#47).
            w.line(&format!("e.tag(minicbor::data::Tag::new({}))?;", tag.0));
            emit_encode_typeref(w, inner, expr, opts, module);
        }
        TypeRef::Choice(_) => {
            // Can't determine variant at compile time — encode as-is
            w.line(&format!("{expr}.encode(e, ctx)?;"));
        }
    }
}

fn encode_call_for_primitive(p: &Primitive, expr: &str) -> String {
    // Value-position primitives (e.u64, e.f64, …) take T by value.  When expr is
    // a deref like (*v) the outer parens are syntactically redundant inside a
    // function-call argument and trigger the unused_parens lint.  Strip them.
    // For method-call primitives (Tstr, Bstr) the parens are necessary to bind
    // the deref before `.as_str()` / `.as_slice()`, so keep expr as-is there.
    let val = if expr.starts_with("(*") && expr.ends_with(')') {
        &expr[1..expr.len() - 1] // (*v) → *v
    } else {
        expr
    };
    match p {
        Primitive::Bool => format!("e.bool({val})"),
        Primitive::Null | Primitive::Undefined => "e.null()".into(),
        Primitive::Uint => format!("e.u64({val})"),
        Primitive::Int => format!("e.i64({val})"),
        // A float16 is written as one (CBOR major type 7, 25; dgtlrift/cddlc#137).
        Primitive::Float16 => format!("e.f16({val})"),
        Primitive::Float32 => format!("e.f32({val})"),
        Primitive::Float64 | Primitive::Float => format!("e.f64({val})"),
        // For owned String / Vec<u8>, use original expr so (*v).as_str() is correct
        Primitive::Tstr => format!("e.str({expr}.as_str())"),
        Primitive::Bstr => format!("e.bytes({expr}.as_slice())"),
        Primitive::Any => format!("e.encode(&{expr})"),
    }
}

// ── Decode helpers ────────────────────────────────────────────────────────────

fn decode_expr_for(ty: &TypeRef, opts: &CodegenOptions) -> String {
    decode_expr_for_in_module(ty, opts, None)
}

fn decode_expr_for_in_module(
    ty: &TypeRef,
    opts: &CodegenOptions,
    module: Option<&IrModule>,
) -> String {
    match plain_alias(ty, module) {
        TypeRef::Primitive(p) => {
            let fn_name = decode_fn_for_primitive(p);
            match p {
                // Owned String types need .to_string() / .to_vec()
                Primitive::Tstr if !opts.no_std =>
                    format!("d.str()?.to_string()"),
                Primitive::Any => "d.decode::<AnyItem>()?".into(),
                Primitive::Bstr if !opts.no_std =>
                    format!("d.bytes()?.to_vec()"),
                Primitive::Tstr => "cddlc_text(d.str()?)?".into(),
                Primitive::Bstr => "cddlc_bytes(d.bytes()?)?".into(),
                _ => format!("d.{fn_name}()?"),
            }
        }
        TypeRef::Named(n) => {
            // Array type aliases (Vec<T>) decode via minicbor's blanket impl
            let is_array = is_container(n, module);
            if has_codec_fns(n, module, opts) {
                // minicbor can't decode a `heapless::Vec`: the array's own function does.
                format!("decode_{}(d, ctx)?", to_snake_case(n))
            } else if is_array {
                format!("d.decode()?")
            } else {
                format!("{}::decode(d, ctx)?", to_pascal_case(n))
            }
        }
        // A tagged member must carry its tag, which is checked and consumed
        // before the value (dgtlrift/cddlc#47).
        TypeRef::Tagged(tag, inner) => format!(
            "{{ let cddlc_pt = d.position(); if d.tag()? != minicbor::data::Tag::new({0}) {{ return Err(DecodeError::message(\"tag {0}\").at(cddlc_pt)); }} {1} }}",
            tag.0,
            decode_expr_for_in_module(inner, opts, module)
        ),
        TypeRef::Choice(_) => "d.decode()?".into(),
    }
}

fn decode_fn_for_primitive(p: &Primitive) -> &'static str {
    match p {
        Primitive::Bool => "bool",
        Primitive::Null | Primitive::Undefined => "null",
        Primitive::Uint => "u64",
        Primitive::Int => "i64",
        Primitive::Float16 => "f16",
        Primitive::Float32 => "f32",
        Primitive::Float64 | Primitive::Float => "f64",
        Primitive::Bstr => "bytes",
        Primitive::Tstr => "str",
        Primitive::Any => "bytes",
    }
}

/// The value a member's constraints are checked on: `val`, or its inner value
/// through each newtype alias (a tagged or constrained one, such as WebDriver
/// BiDi's `js-uint = 0..9007199254740991`, held as `JsUint(pub u64)`), so
/// `? max: (js-uint .ge 1)` compares the `u64` (dgtlrift/cddlc#150).
fn checked_value(ty: &TypeRef, val: &str, module: Option<&IrModule>) -> String {
    let mut expr = val.to_owned();
    let mut ty = ty;
    let mut hops = 0;
    while let (TypeRef::Named(n), Some(m)) = (ty, module) {
        let Some(TypeDef::Alias(a)) = m.get(n) else {
            break;
        };
        if a.tagged.is_some() || !a.constraints.is_empty() {
            expr.push_str(".0");
        }
        ty = &a.ty;
        hops += 1;
        if hops > 16 {
            break;
        }
    }
    expr
}

fn emit_field_validation(
    w: &mut IndentWriter,
    constraints: &[Constraint],
    val_expr: &str,
    field_name: &str,
) {
    for c in constraints {
        if let Some(check) = constraint_to_rust_check(c, val_expr) {
            w.line(&format!("if !({check}) {{"));
            w.indent();
            // At the value, a constraint (dgtlrift/cddlc#164).
            w.line(&format!(
                "return Err(DecodeError::message({}).at(_cddlc_pv));",
                cddlc_codegen::string_literal(
                    &format!(
                        "constraint: {}",
                        cddlc_codegen::describe::constraint_description(c)
                    ),
                    cddlc_codegen::StringSyntax::Rust
                )
            ));
            let _ = field_name;
            w.dedent();
            w.line("}");
        }
    }
}

// ── Type string helpers ───────────────────────────────────────────────────────

/// A struct member's Rust type: [`field_type_str`], with a `Box` around a
/// type that holds the struct again (dgtlrift/cddlc#139).
fn member_type(
    struct_name: &str,
    f: &FieldDef,
    opts: &CodegenOptions,
    module: &IrModule,
) -> String {
    let sized = sized_for(&f.constraints, opts);
    let opts = &sized;
    if is_boxed(struct_name, &f.ty, module) {
        let base = typeref_to_rust(&f.ty, opts);
        match f.occurrence {
            Occurrence::Optional => return format!("Option<Box<{base}>>"),
            Occurrence::Required => return format!("Box<{base}>"),
            _ => {}
        }
    }
    // A member of a plain alias of a primitive holds the primitive: the
    // alias of a bstr is a `ByteVec` (for arrays of it), which has no
    // `Default` (dgtlrift/cddlc#179).
    field_type_str(member_alias(&f.ty, module, opts), &f.occurrence, opts)
}

/// A member's type as declared: its own, unless it's a plain alias of a byte
/// string outside `--no-std`, a `ByteVec` (for arrays of it) that a member
/// can't hold, as it has no `Default` (dgtlrift/cddlc#179).
fn member_alias<'a>(ty: &'a TypeRef, module: &'a IrModule, opts: &CodegenOptions) -> &'a TypeRef {
    match plain_alias(ty, Some(module)) {
        p @ TypeRef::Primitive(Primitive::Bstr) if !opts.no_std && !opts.is_json() => p,
        _ => ty,
    }
}

/// The primitive a plain alias names (`v = bstr`: no constraints, no tag),
/// through aliases of aliases; `ty` itself otherwise. Its members are encoded
/// and decoded as that primitive (dgtlrift/cddlc#179).
fn plain_alias<'a>(ty: &'a TypeRef, module: Option<&'a IrModule>) -> &'a TypeRef {
    let mut ty = ty;
    for _ in 0..8 {
        let TypeRef::Named(n) = ty else { break };
        match module.and_then(|m| m.get(n)) {
            Some(TypeDef::Alias(a))
                if a.constraints.is_empty()
                    && a.tagged.is_none()
                    && matches!(a.ty, TypeRef::Primitive(_) | TypeRef::Named(_)) =>
            {
                ty = &a.ty
            }
            _ => break,
        }
    }
    ty
}

fn field_type_str(ty: &TypeRef, occ: &Occurrence, opts: &CodegenOptions) -> String {
    let base = typeref_to_rust(ty, opts);
    match occ {
        Occurrence::Optional => format!("Option<{base}>"),
        Occurrence::ZeroOrMore { capacity }
        | Occurrence::OneOrMore { capacity }
        | Occurrence::Bounded { capacity, .. } => {
            let cap = capacity_value(capacity, opts.max_array);
            // In the generated crate, the type depends on the no-std feature.
            // We emit the std form here; the no-std form is handled at the
            // type alias level via #[cfg] in emit_array.
            // The crate depends on heapless only with --no-std, so a std
            // build holds a repeated member in a Vec.
            if opts.no_std {
                format!("heapless::Vec<{base}, {cap}>")
            } else {
                format!("Vec<{base}>")
            }
        }
        Occurrence::Required => base,
    }
}

fn typeref_to_rust(ty: &TypeRef, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Primitive(p) => rust_primitive(p, opts),
        TypeRef::Named(n) => to_pascal_case(n),
        TypeRef::Tagged(_, inner) => typeref_to_rust(inner, opts),
        TypeRef::Choice(cs) => {
            // Inline choices are rare in field position; use the first variant
            cs.first()
                .map(|c| typeref_to_rust(c, opts))
                .unwrap_or_else(|| "()".into())
        }
    }
}

fn is_integer(p: &Primitive) -> bool {
    matches!(p, Primitive::Uint | Primitive::Int)
}

fn is_float(p: &Primitive) -> bool {
    matches!(
        p,
        Primitive::Float | Primitive::Float16 | Primitive::Float32 | Primitive::Float64
    )
}

fn emit_doc(w: &mut IndentWriter, doc: Option<&str>) {
    cddlc_codegen::emit_doc_lines(w, doc, cddlc_codegen::DocStyle::Line("///"));
}
// ── Cargo.toml generation ─────────────────────────────────────────────────────

fn emit_cargo_toml(
    crate_name: &str,
    opts: &CodegenOptions,
    boxes: bool,
    several_rests: bool,
) -> String {
    let mut s = String::new();
    s.push_str(&cddlc_codegen::header_text(
        opts,
        cddlc_codegen::CommentStyle::Hash,
    ));
    s.push_str("[package]\n");
    s.push_str(&format!("name    = {:?}\n", crate_name));
    s.push_str("version = \"0.1.0\"\n");
    s.push_str("edition = \"2021\"\n");
    s.push('\n');
    s.push_str("[dependencies]\n");
    if opts.is_json() {
        s.push_str("serde      = { version = \"1\", features = [\"derive\"] }\n");
        // A map with several computed members routes its other entries in
        // the order they're written (dgtlrift/cddlc#136).
        if several_rests {
            s.push_str("serde_json = { version = \"1\", features = [\"preserve_order\"] }\n");
        } else {
            s.push_str("serde_json = \"1\"\n");
        }
        s.push_str("base64     = \"0.23\"\n");
        s.push('\n');
        s.push_str("[dev-dependencies]\n");
        s.push_str("# The round-trip tests also go through CBOR.\n");
        s.push_str("ciborium = \"0.2\"\n");
    } else {
        s.push_str("minicbor = { version = \"2.3\", features = [\"derive\"] }\n");
        if opts.no_std {
            // `--no-std` types are heapless whatever the features (dgtlrift/cddlc#65).
            s.push_str("heapless = \"0.9\"\n");
        } else {
            s.push_str("heapless = { version = \"0.9\", optional = true }\n");
        }
        s.push('\n');
        s.push_str("[features]\n");
        // Outside no-std the types are `Vec` and `String`, which need minicbor's alloc.
        s.push_str("default = [\"alloc\"]\n");
        s.push_str("alloc   = [\"minicbor/alloc\"]\n");
        // A recursive type holds a `Box`, so even no-std needs an allocator
        // (dgtlrift/cddlc#139).
        match (opts.no_std, boxes) {
            (true, false) => s.push_str("no-std  = []\n"),
            (true, true) => s.push_str("no-std  = [\"alloc\"]\n"),
            (false, false) => s.push_str("no-std  = [\"heapless\"]\n"),
            (false, true) => s.push_str("no-std  = [\"heapless\", \"alloc\"]\n"),
        }
        s.push('\n');
        s.push_str("[dev-dependencies]\n");
        s.push_str("minicbor = { version = \"2.3\", features = [\"derive\", \"alloc\"] }\n");
    }
    if opts.dcbor {
        s.push('\n');
        s.push_str("# dCBOR deterministic encoding enabled\n");
    }
    s
}

// ── Roundtrip test generation ─────────────────────────────────────────────────

fn emit_roundtrip_tests(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(4);
    let crate_name = format!("{}_cbor", to_snake_case(&module.name));

    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Roundtrip encode/decode tests");
    w.blank();
    w.line(&format!("use {}::*;", crate_name));
    w.blank();

    for (_, def) in &module.types {
        match def {
            TypeDef::Struct(s) => emit_struct_roundtrip(&mut w, s, module, opts),
            TypeDef::Enum(e) => emit_enum_roundtrip(&mut w, e, module, opts),
            TypeDef::Alias(a) => emit_alias_roundtrip(&mut w, a, module, opts),
            TypeDef::Array(a) => emit_array_roundtrip(&mut w, a, module, opts),
            TypeDef::Map(m) => emit_map_roundtrip(&mut w, m, opts),
        }
        w.blank();
    }

    w.finish()
}

fn emit_struct_roundtrip(
    w: &mut IndentWriter,
    s: &StructDef,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    let type_name = to_pascal_case(&s.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&s.name));

    // Tier 1: default roundtrip, when the default encodes (a `+` member
    // needs an item).
    // Nor when a required member is an array or a map that needs items
    // (dgtlrift/cddlc#505).
    if cddlc_codegen::default_is_encodable(s) && struct_default_ok(s, module, &mut Vec::new()) {
        w.line("#[test]");
        w.line(&format!("fn {test_name}_default() {{"));
        w.indent();
        w.line(&format!("let original = {}::default();", type_name));
        w.line("let mut buf = Vec::new();");
        w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
        w.line(&format!(
            "let decoded: {} = minicbor::decode(&buf).expect(\"decode\");",
            type_name
        ));
        w.line("assert_eq!(original, decoded);");
        w.dedent();
        w.line("}");
        w.blank();
    }

    // Tier 2: explicit values test, when each member's value is valid: a
    // `Default` holding an empty array or map that needs items isn't
    // (dgtlrift/cddlc#505).
    let explicit_ok = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .all(|f| match &f.ty {
            TypeRef::Named(n) if counted_value(&f.ty, module, opts).is_some() => {
                counted_items_ok(n, module)
            }
            ty => default_ok(ty, module, &mut Vec::new()),
        });
    w.line(if explicit_ok {
        "#[test]"
    } else {
        "#[cfg(any())]"
    });
    w.line(&format!("fn {test_name}_explicit() {{"));
    w.indent();
    w.line(&format!("let original = {} {{", type_name));
    w.indent();
    for f in &s.fields {
        let fname = field_ident(&f.name);
        // For Named types that are constrained tstr aliases, use a valid string value.
        let val = match (&f.occurrence, &f.ty) {
            (Occurrence::Required, _) if field_literal(f).is_some() => {
                literal_value_expr(field_literal(f).expect("checked"), opts.no_std)
            }
            (Occurrence::Required, TypeRef::Primitive(p))
                if bits_value(&f.constraints, p, opts).is_some() =>
            {
                bits_value(&f.constraints, p, opts).expect("checked")
            }
            (Occurrence::Required, _) if regexp_value(f, opts).is_some() => {
                regexp_value(f, opts).expect("checked")
            }
            (Occurrence::Required, TypeRef::Primitive(_))
                if float_value(&f.ty, &f.constraints, 1.5).is_some() =>
            {
                float_value(&f.ty, &f.constraints, 1.5).expect("checked")
            }
            (Occurrence::Required, TypeRef::Named(n)) => {
                if let Some(v) = tstr_test_value_for(n, module, opts) {
                    v
                } else if let Some(v) = counted_value(&f.ty, module, opts) {
                    v
                } else {
                    default_value_expr(plain_alias(&f.ty, Some(module)), &f.occurrence, opts)
                }
            }
            (Occurrence::Required, TypeRef::Tagged(_, inner)) => {
                if let TypeRef::Named(n) = inner.as_ref() {
                    if let Some(v) = tstr_test_value_for(n, module, opts) {
                        v
                    } else {
                        default_value_expr(plain_alias(&f.ty, Some(module)), &f.occurrence, opts)
                    }
                } else {
                    default_value_expr(plain_alias(&f.ty, Some(module)), &f.occurrence, opts)
                }
            }
            _ => default_value_expr(plain_alias(&f.ty, Some(module)), &f.occurrence, opts),
        };
        let val = if f.occurrence.is_required() && is_boxed(&s.name, &f.ty, module) {
            format!("Box::new({val})")
        } else {
            val
        };
        w.line(&format!("{fname}: {val},"));
    }
    if let Some(r) = &s.rest {
        w.line(&format!(
            "{}: {},",
            field_ident(&r.name),
            rest_test_value(s, 0, module, opts)
        ));
    }
    // Another computed member gets an entry only when it needs one: an
    // earlier member might take it back otherwise (dgtlrift/cddlc#136).
    for (i, r) in s.more_rests.iter().enumerate() {
        let val = if cddlc_ir::member_bounds(&r.occurrence).0 > 0 {
            rest_test_value(s, i + 1, module, opts)
        } else {
            "Default::default()".into()
        };
        w.line(&format!("{}: {val},", field_ident(&r.name)));
    }
    if !s.more_rests.is_empty() {
        w.line(&format!(
            "{}: Default::default(),",
            wire_order_names(s, module).field
        ));
    }
    w.dedent();
    w.line("};");
    w.line("let mut buf = Vec::new();");
    w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
    w.line(&format!(
        "let decoded: {} = minicbor::decode(&buf).expect(\"decode\");",
        type_name
    ));
    w.line("assert_eq!(original, decoded);");
    // Decoding keeps the order the other entries came in (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() {
        w.line(&format!(
            "let walk = |m: &{type_name}| m.others().map(|o| format!(\"{{o:?}}\")).collect::<Vec<_>>();"
        ));
        w.line("assert_eq!(walk(&original), walk(&decoded));");
        w.line(&format!(
            "assert_eq!(decoded.{}.0.len(), walk(&decoded).len());",
            wire_order_names(s, module).field
        ));
    }
    w.dedent();
    w.line("}");
}

/// Whether `name` is a struct encoded as a map.
fn is_map_struct(name: &str, module: &IrModule) -> bool {
    matches!(module.get(name), Some(TypeDef::Struct(s)) if s.encoding == cddlc_ir::StructEncoding::Map)
}

/// Whether `ty`'s `Default` decodes back: it holds no empty array or map
/// that needs items, down through its required members, its default variant
/// and its aliases (dgtlrift/cddlc#505).
fn default_ok(ty: &TypeRef, module: &IrModule, seen: &mut Vec<String>) -> bool {
    match ty {
        TypeRef::Named(n) => {
            if seen.iter().any(|s| s == n.as_str()) {
                return true;
            }
            seen.push(n.to_string());
            let ok = match module.get(n) {
                Some(TypeDef::Array(a)) => cddlc_codegen::may_be_empty(&a.occurrence),
                Some(TypeDef::Map(m)) => cddlc_codegen::may_be_empty(&m.occurrence),
                Some(TypeDef::Alias(a)) => default_ok(&a.ty, module, seen),
                Some(TypeDef::Enum(e)) => {
                    default_variant(e, module).is_none_or(|v| default_ok(&v.ty, module, seen))
                }
                Some(TypeDef::Struct(s)) => struct_default_ok(s, module, seen),
                None => true,
            };
            seen.pop();
            ok
        }
        TypeRef::Tagged(_, inner) => default_ok(inner, module, seen),
        TypeRef::Choice(cs) => cs.first().is_none_or(|c| default_ok(c, module, seen)),
        TypeRef::Primitive(_) => true,
    }
}

/// [`default_ok`] for a struct: its required members' defaults, and no
/// repeated member or computed key that needs an entry.
fn struct_default_ok(s: &StructDef, module: &IrModule, seen: &mut Vec<String>) -> bool {
    s.fields.iter().all(|f| {
        if f.occurrence.is_repeated() {
            cddlc_codegen::repeat_bounds(&f.occurrence).0 == 0
        } else {
            !f.occurrence.is_required() || default_ok(&f.ty, module, seen)
        }
    }) && s
        .rest
        .iter()
        .chain(&s.more_rests)
        .all(|r| cddlc_ir::member_bounds(&r.occurrence).0 == 0)
}

/// Whether [`counted_value`]'s items or entry, `Default`s, are valid.
fn counted_items_ok(n: &str, module: &IrModule) -> bool {
    match module.get(n) {
        Some(TypeDef::Array(a)) => default_ok(&a.element, module, &mut Vec::new()),
        Some(TypeDef::Map(m)) => {
            default_ok(&m.key_ty, module, &mut Vec::new())
                && default_ok(&m.val_ty, module, &mut Vec::new())
        }
        Some(TypeDef::Alias(a)) => match &a.ty {
            TypeRef::Named(m) => counted_items_ok(m, module),
            _ => true,
        },
        _ => true,
    }
}

/// A test value of a counted array or map: the fewest items, or one entry
/// (dgtlrift/cddlc#505).
fn counted_value(ty: &TypeRef, module: &IrModule, opts: &CodegenOptions) -> Option<String> {
    let TypeRef::Named(n) = ty else { return None };
    match module.get(n) {
        Some(TypeDef::Array(a)) if !cddlc_codegen::may_be_empty(&a.occurrence) => {
            let min = cddlc_codegen::fill_count(&a.occurrence, 0);
            Some(format!(
                "(0..{min}).map(|_| ({}).into()).collect::<{}>()",
                primitive_default_expr(&a.element, opts),
                to_pascal_case(n)
            ))
        }
        Some(TypeDef::Map(m)) if !cddlc_codegen::may_be_empty(&m.occurrence) => Some(format!(
            "{{ let mut m = {}::new(); let _ = m.insert(({}).into(), ({}).into()); m }}",
            to_pascal_case(n),
            primitive_default_expr(&m.key_ty, opts),
            primitive_default_expr(&m.val_ty, opts)
        )),
        Some(TypeDef::Alias(a)) if a.constraints.is_empty() && a.tagged.is_none() => {
            counted_value(&a.ty, module, opts)
        }
        _ => None,
    }
}

fn emit_enum_roundtrip(
    w: &mut IndentWriter,
    e: &EnumDef,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    let type_name = to_pascal_case(&e.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&e.name));
    let mut used_tests = HashSet::from([format!("{test_name}_default")]);

    // Its default is its default variant's, which may hold an empty array or
    // map that needs items (dgtlrift/cddlc#505).
    let default_valid =
        default_variant(e, module).is_none_or(|v| default_ok(&v.ty, module, &mut Vec::new()));
    w.line(if default_valid {
        "#[test]"
    } else {
        "#[cfg(any())]"
    });
    w.line(&format!("fn {test_name}_default() {{"));
    w.indent();
    w.line(&format!("let original = {}::default();", type_name));
    w.line("let mut buf = Vec::new();");
    w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
    w.line(&format!(
        "let decoded: {} = minicbor::decode(&buf).expect(\"decode\");",
        type_name
    ));
    w.line("assert_eq!(original, decoded);");
    w.dedent();
    w.line("}");

    // Test each variant
    for v in &e.variants {
        let vname = to_pascal_case(&v.name);
        let construct = match &v.ty {
            TypeRef::Primitive(Primitive::Tstr) => {
                let s = variant_str(v);
                if opts.no_std {
                    format!(
                        "{}::{}({})",
                        type_name,
                        vname,
                        no_std_text(&format!("{s:?}"))
                    )
                } else {
                    format!("{}::{}({:?}.to_string())", type_name, vname, s)
                }
            }
            TypeRef::Primitive(Primitive::Uint) => {
                let val = v
                    .name
                    .as_str()
                    .strip_prefix("Variant")
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|n| format!("{n}u64"))
                    .unwrap_or_else(|| "0u64".into());
                format!("{}::{}({})", type_name, vname, val)
            }
            TypeRef::Primitive(Primitive::Int) => {
                let val = v
                    .name
                    .as_str()
                    .strip_prefix("Variant")
                    .and_then(|s| s.parse::<i64>().ok())
                    .map(|n| format!("{n}i64"))
                    .unwrap_or_else(|| int_variant_value(v));
                format!("{}::{}({})", type_name, vname, val)
            }
            TypeRef::Primitive(Primitive::Bool) => format!("{}::{}(false)", type_name, vname),
            TypeRef::Primitive(Primitive::Null) => format!("{}::{}", type_name, vname),
            // A variant of a map type (dgtlrift/cddlc#102).
            TypeRef::Named(n) if is_map_struct(n, module) => {
                if is_boxed(&e.name, &v.ty, module) {
                    format!(
                        "{}::{}(Box::new({}::default()))",
                        type_name,
                        vname,
                        to_pascal_case(n)
                    )
                } else {
                    format!("{}::{}({}::default())", type_name, vname, to_pascal_case(n))
                }
            }
            _ => continue,
        };

        let var_test = variant_test_name(&test_name, &v.name, &mut used_tests);

        w.blank();
        // A map variant's `Default` may not be valid (dgtlrift/cddlc#505).
        w.line(if default_ok(&v.ty, module, &mut Vec::new()) {
            "#[test]"
        } else {
            "#[cfg(any())]"
        });
        w.line(&format!("fn {var_test}() {{"));
        w.indent();
        w.line(&format!("let original = {construct};"));
        w.line("let mut buf = Vec::new();");
        w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
        w.line(&format!(
            "let decoded: {} = minicbor::decode(&buf).expect(\"decode\");",
            type_name
        ));
        // A map variant with the same members as an earlier one decodes as
        // that one, to the same encoding (dgtlrift/cddlc#192).
        if cddlc_codegen::decodes_as_earlier(e, v, module) {
            w.line("assert_eq!(minicbor::to_vec(&decoded).expect(\"encode\"), buf);");
        } else {
            w.line("assert_eq!(original, decoded);");
        }
        w.dedent();
        w.line("}");
    }
}

/// Names the roundtrip test for one enum variant: `{test_name}_{variant}`,
/// unless that is already taken in this enum — by the `Default` derive's
/// `{test_name}_default` test (a variant named `default`, issue #16) or by a
/// variant whose name differs only in case or `-`/`_`. A taken name becomes
/// `{test_name}_variant_{variant}`, then gets a numeric suffix if needed.
fn variant_test_name(test_name: &str, variant: &str, used: &mut HashSet<String>) -> String {
    let variant = to_snake_case(&variant.to_lowercase());
    let mut name = format!("{test_name}_{variant}");
    if used.contains(&name) {
        let base = format!("{test_name}_variant_{variant}");
        name = base.clone();
        let mut n = 2;
        while used.contains(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
    }
    used.insert(name.clone());
    name
}

fn emit_alias_roundtrip(
    w: &mut IndentWriter,
    a: &AliasDef,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    if a.constraints.is_empty() && a.tagged.is_none() {
        return; // simple alias — no interesting test to write
    }

    let type_name = to_pascal_case(&a.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&a.name));

    // Tier 1: default roundtrip (constrained newtype), when its `Default` is
    // valid (dgtlrift/cddlc#505).
    w.line(if default_ok(&a.ty, module, &mut Vec::new()) {
        "#[test]"
    } else {
        "#[cfg(any())]"
    });
    w.line(&format!("fn {test_name}_default() {{"));
    w.indent();
    w.line(&format!("let original = {}::default();", type_name));
    w.line("let mut buf = Vec::new();");
    w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
    w.line(&format!(
        "let decoded: {} = minicbor::decode(&buf).expect(\"decode\");",
        type_name
    ));
    w.line("assert_eq!(original, decoded);");
    w.dedent();
    w.line("}");

    // Another text or byte string than its literal: a constraint violation,
    // as every language reports it (dgtlrift/cddlc#356).
    let other = match (&a.ty, a.constraints.as_slice()) {
        (TypeRef::Primitive(Primitive::Tstr), [Constraint::Eq(LiteralValue::Text(t))])
            if !t.is_empty() =>
        {
            Some("0x60")
        }
        (TypeRef::Primitive(Primitive::Bstr), [Constraint::Eq(LiteralValue::Bytes(b))])
            if !b.is_empty() =>
        {
            Some("0x40")
        }
        _ => None,
    };
    if let (Some(empty), None, false) = (other, a.tagged, opts.no_std) {
        w.blank();
        w.line("#[test]");
        w.line(&format!("fn {test_name}_other_value_is_a_constraint() {{"));
        w.indent();
        w.line(&format!(
            "let e = cddlc_runtime::errors::decode::<{type_name}>(&[{empty}]).unwrap_err();"
        ));
        w.line("assert!(e.constraint, \"{e:?}\");");
        w.line("assert!(e.expected.starts_with(\"must equal \"), \"{e:?}\");");
        w.dedent();
        w.line("}");
    }

    // Tag verification test
    if let Some(tag) = a.tagged {
        w.blank();
        w.line("#[test]");
        w.line(&format!("fn {test_name}_tag_present() {{"));
        w.indent();
        w.line(&format!("let original = {}::default();", type_name));
        w.line("let mut buf = Vec::new();");
        w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
        w.line(&format!(
            "// CBOR tag({}) must be the first byte group",
            tag.0
        ));
        w.line("assert!(buf.len() >= 2, \"encoded output too short to contain tag\");");
        w.dedent();
        w.line("}");
    }

    // Tier 2: constraint violation test (valid value roundtrips, invalid rejected)
    for c in &a.constraints {
        match c {
            cddlc_ir::Constraint::SizeExact(n) => {
                let Some(valid_val) = sized_value(&a.ty, *n, opts) else {
                    continue;
                };
                w.blank();
                w.line("#[test]");
                w.line(&format!("fn {test_name}_valid_size() {{"));
                w.indent();
                w.line(&format!("let original = {}({});", type_name, valid_val));
                w.line("let mut buf = Vec::new();");
                w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
                w.line(&format!(
                    "let decoded: {} = minicbor::decode(&buf).expect(\"decode valid\");",
                    type_name
                ));
                w.line("assert_eq!(original, decoded);");
                w.dedent();
                w.line("}");
            }
            cddlc_ir::Constraint::ValueRangeInt { min, max, .. } => {
                if let Some(lo) = min {
                    let mid = if let Some(hi) = max {
                        (lo + hi) / 2
                    } else {
                        *lo
                    };
                    w.blank();
                    w.line("#[test]");
                    w.line(&format!("fn {test_name}_in_range() {{"));
                    w.indent();
                    w.line(&format!("let original = {}({mid}i64);", type_name));
                    w.line("let mut buf = Vec::new();");
                    w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
                    w.line(&format!(
                        "let decoded: {} = minicbor::decode(&buf).expect(\"decode\");",
                        type_name
                    ));
                    w.line("assert_eq!(original, decoded);");
                    w.dedent();
                    w.line("}");
                }
            }
            _ => {}
        }
    }
}

fn emit_map_roundtrip(w: &mut IndentWriter, m: &MapDef, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&m.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&m.name));
    let key = primitive_default_expr(&m.key_ty, opts);
    let val = primitive_default_expr(&m.val_ty, opts);
    w.line("#[allow(unexpected_cfgs)]");
    w.line("#[cfg(not(feature = \"no-std\"))]");
    w.line("#[test]");
    w.line(&format!("fn {test_name}() {{"));
    w.indent();
    if opts.no_std {
        let snake = to_snake_case(&m.name);
        w.line(&format!("let mut original = {type_name}::new();"));
        w.line(&format!(
            "original.insert({key}, {val}).expect(\"capacity\");"
        ));
        w.line("let mut buf = Vec::new();");
        w.line(&format!("encode_{snake}(&original, &mut minicbor::Encoder::new(&mut buf), &mut ()).expect(\"encode\");"));
        w.line(&format!("let decoded = decode_{snake}(&mut minicbor::Decoder::new(&buf), &mut ()).expect(\"decode\");"));
    } else {
        // `.into()` makes a `ByteVec` or `Tagged` key or value from the plain one.
        w.line(&format!("let mut original = {type_name}::new();"));
        // Parenthesized: `-1i64.into()` would negate the converted value.
        w.line(&format!("original.insert(({key}).into(), ({val}).into());"));
        w.line("let mut buf = Vec::new();");
        w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
        w.line(&format!(
            "let decoded: {type_name} = minicbor::decode(&buf).expect(\"decode\");"
        ));
    }
    w.line("assert_eq!(original, decoded);");
    w.dedent();
    w.line("}");
}

fn emit_array_roundtrip(
    w: &mut IndentWriter,
    a: &ArrayDef,
    module: &IrModule,
    opts: &CodegenOptions,
) {
    // Arrays are type aliases — test via the element type directly
    let type_name = to_pascal_case(&a.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&a.name));
    // The fewest items it needs, when it can't be empty (dgtlrift/cddlc#505).
    let fewest = (!cddlc_codegen::may_be_empty(&a.occurrence)).then(|| {
        format!(
            "(0..{}).map(|_| ({}).into()).collect()",
            cddlc_codegen::fill_count(&a.occurrence, 0),
            primitive_default_expr(&a.element, opts)
        )
    });
    // Its items' `Default` may not be valid (dgtlrift/cddlc#505).
    let test_attr = if fewest.is_none() || default_ok(&a.element, module, &mut Vec::new()) {
        "#[test]"
    } else {
        "#[cfg(any())]"
    };
    if a.flat {
        // A repeated group goes through its own encode/decode functions.
        let snake = to_snake_case(&a.name);
        if !opts.no_std {
            w.line("#[allow(unexpected_cfgs)]");
            w.line("#[cfg(not(feature = \"no-std\"))]");
        }
        w.line(test_attr);
        w.line(&format!("fn {test_name}_empty() {{"));
        w.indent();
        match &fewest {
            Some(v) => w.line(&format!("let original: {type_name} = {v};")),
            None => w.line(&format!("let original = {type_name}::new();")),
        }
        w.line("let mut buf = Vec::new();");
        w.line(&format!("encode_{snake}(&original, &mut minicbor::Encoder::new(&mut buf), &mut ()).expect(\"encode\");"));
        w.line(&format!("let decoded = decode_{snake}(&mut minicbor::Decoder::new(&buf), &mut ()).expect(\"decode\");"));
        w.line("assert_eq!(original, decoded);");
        w.dedent();
        w.line("}");
        return;
    }
    if opts.no_std {
        // A heapless array goes through its own encode/decode functions.
        let snake = to_snake_case(&a.name);
        w.line(test_attr);
        w.line(&format!("fn {test_name}_empty() {{"));
        w.indent();
        match &fewest {
            Some(v) => w.line(&format!("let original: {type_name} = {v};")),
            None => w.line(&format!(
                "let original: {type_name} = heapless::Vec::new();"
            )),
        }
        w.line("let mut buf = Vec::new();");
        w.line(&format!("encode_{snake}(&original, &mut minicbor::Encoder::new(&mut buf), &mut ()).expect(\"encode\");"));
        w.line(&format!("let decoded = decode_{snake}(&mut minicbor::Decoder::new(&buf), &mut ()).expect(\"decode\");"));
        w.line("assert_eq!(original, decoded);");
        w.dedent();
        w.line("}");
        return;
    }

    w.line("#[allow(unexpected_cfgs)]");
    w.line("#[cfg(not(feature = \"no-std\"))]");
    w.line(test_attr);
    w.line(&format!("fn {test_name}_empty() {{"));
    w.indent();
    match &fewest {
        Some(v) => w.line(&format!("let original: {type_name} = {v};")),
        None => w.line(&format!("let original: {type_name} = Vec::new();")),
    }
    w.line("let mut buf = Vec::new();");
    w.line("minicbor::encode(&original, &mut buf).expect(\"encode\");");
    w.line(&format!(
        "let decoded: {} = minicbor::decode(&buf).expect(\"decode\");",
        type_name
    ));
    w.line("assert_eq!(original, decoded);");
    w.dedent();
    w.line("}");
}

// ── Default value expression helpers ─────────────────────────────────────────

/// A value `.bits` allows: every allowed bit set (dgtlrift/cddlc#107).
fn bits_value(constraints: &[Constraint], p: &Primitive, opts: &CodegenOptions) -> Option<String> {
    let bits = constraints.iter().find_map(|c| match c {
        Constraint::Bits(b) => Some(b),
        _ => None,
    })?;
    match p {
        Primitive::Uint => Some(format!("{:#x}u64", cddlc_codegen::bits_mask_u64(bits))),
        Primitive::Bstr => {
            let bytes = cddlc_codegen::bits_mask_bytes(bits)
                .iter()
                .map(|b| format!("{b:#04x}u8"))
                .collect::<Vec<_>>()
                .join(", ");
            Some(if opts.no_std {
                no_std_bytes(&format!("&[{bytes}]"))
            } else {
                format!("vec![{bytes}]")
            })
        }
        _ => None,
    }
}

fn default_value_expr(ty: &TypeRef, occ: &Occurrence, opts: &CodegenOptions) -> String {
    match occ {
        Occurrence::Optional => "None".into(),
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            // As many items as the member needs (`+`: one), so it encodes.
            let (min, _) = cddlc_codegen::repeat_bounds(occ);
            match (min, opts.no_std) {
                (0, true) => "heapless::Vec::new()".into(),
                (0, false) => "Vec::new()".into(),
                (n, _) => format!(
                    "(0..{n}).map(|_| {}).collect()",
                    primitive_default_expr(ty, opts)
                ),
            }
        }
        Occurrence::Required => primitive_default_expr(ty, opts),
    }
}

fn primitive_default_expr(ty: &TypeRef, opts: &CodegenOptions) -> String {
    match ty {
        // `any`: the item `1` (dgtlrift/cddlc#178), not `null`, which an
        // optional member would read as absent.
        TypeRef::Primitive(Primitive::Any) if opts.is_json() => "serde_json::Value::from(1)".into(),
        TypeRef::Primitive(Primitive::Any) if opts.no_std => {
            format!("AnyItem({})", no_std_bytes("&[0x01u8]"))
        }
        TypeRef::Primitive(Primitive::Any) => "AnyItem(vec![0x01u8])".into(),
        TypeRef::Primitive(Primitive::Bstr) if opts.no_std => no_std_bytes("&[0xf6u8]"),
        TypeRef::Primitive(Primitive::Tstr) if opts.no_std => no_std_text("\"hello\""),
        TypeRef::Primitive(p) => match p {
            Primitive::Bool => "true".into(),
            Primitive::Null | Primitive::Undefined => "()".into(),
            Primitive::Uint => "42u64".into(),
            Primitive::Int => "-1i64".into(),
            Primitive::Float16 | Primitive::Float32 => "1.0f32".into(),
            Primitive::Float64 | Primitive::Float => "1.0f64".into(),
            Primitive::Bstr => "vec![0xf6u8]".into(),
            Primitive::Any => "AnyItem(vec![0x01u8])".into(),
            Primitive::Tstr => r#""hello".to_string()"#.into(),
        },
        TypeRef::Named(n) => format!("{}::default()", to_pascal_case(n)),
        TypeRef::Tagged(_, inner) => primitive_default_expr(inner, opts),
        TypeRef::Choice(cs) => cs
            .first()
            .map(|c| primitive_default_expr(c, opts))
            .unwrap_or_else(|| "Default::default()".into()),
    }
}

fn tstr_test_value_for(
    type_name: &str,
    module: &IrModule,
    opts: &CodegenOptions,
) -> Option<String> {
    match module.types.get(type_name)? {
        TypeDef::Alias(a) if matches!(&a.ty, TypeRef::Primitive(Primitive::Tstr)) => {
            let n = a.constraints.iter().find_map(|c| match c {
                Constraint::SizeExact(n) => Some(*n),
                Constraint::SizeRange { min: Some(n), .. } => Some(*n),
                _ => None,
            })?;
            Some(format!(
                "{}({})",
                to_pascal_case(type_name),
                sized_value(&a.ty, n, opts)?
            ))
        }
        _ => None,
    }
}

// ── JSON backend ──────────────────────────────────────────────────────────────

fn emit_module_json(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(4);

    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Format: JSON (RFC 8259)");
    if opts.dcbor {
        w.line("// Encoding: deterministic (key sorting enabled)");
    }
    w.blank();

    w.line("use serde::{Deserialize, Serialize};");
    w.blank();
    if module_has_several_rests(module) {
        w.line("/// cddlc's runtime types, apart from the schema's.");
        w.line(&format!("pub mod {RUNTIME_MOD} {{"));
        w.indent();
        emit_wire_order_type(&mut w);
        w.dedent();
        w.line("}");
        w.blank();
    }
    if cddlc_codegen::module_uses_bits(module) {
        emit_bits_check(&mut w, module);
        w.blank();
    }
    if module_matches_records(module) {
        emit_match_fn(&mut w);
    }

    w.line("/// Byte strings (`bstr`), in the form each serde format expects.");
    w.line("///");
    w.line(
        "/// Human-readable formats such as JSON get base64url text (RFC 8949 section 6.1), binary",
    );
    w.line("/// ones such as CBOR a native byte string. Decoding accepts both, as serde's buffering for");
    w.line("/// untagged enums reports itself human-readable in any format.");
    w.line("#[allow(dead_code)]");
    w.line("mod base64url_serde {");
    w.line("    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};");
    w.line("    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};");
    w.blank();
    w.line("    pub fn serialize<CddlcS: Serializer>(v: &[u8], s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.line("        if s.is_human_readable() {");
    w.line("            s.serialize_str(&URL_SAFE_NO_PAD.encode(v))");
    w.line("        } else {");
    w.line("            s.serialize_bytes(v)");
    w.line("        }");
    w.line("    }");
    w.blank();
    w.line("    struct BytesVisitor;");
    w.blank();
    w.line("    impl<'de> de::Visitor<'de> for BytesVisitor {");
    w.line("        type Value = Vec<u8>;");
    w.blank();
    w.line("        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {");
    w.line("            f.write_str(\"a byte string, or base64url text\")");
    w.line("        }");
    w.blank();
    w.line("        fn visit_str<E: de::Error>(self, v: &str) -> Result<Vec<u8>, E> {");
    w.line("            URL_SAFE_NO_PAD.decode(v).map_err(E::custom)");
    w.line("        }");
    w.blank();
    w.line("        fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {");
    w.line("            Ok(v.to_vec())");
    w.line("        }");
    w.blank();
    w.line("        fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Vec<u8>, E> {");
    w.line("            Ok(v)");
    w.line("        }");
    w.line("    }");
    w.blank();
    w.line("    pub fn deserialize<'de, CddlcD: Deserializer<'de>>(d: CddlcD) -> Result<Vec<u8>, CddlcD::Error> {");
    w.line("        if d.is_human_readable() {");
    w.line("            d.deserialize_str(BytesVisitor)");
    w.line("        } else {");
    w.line("            d.deserialize_byte_buf(BytesVisitor)");
    w.line("        }");
    w.line("    }");
    w.blank();
    w.line("    /// A byte string borrowed for serializing.");
    w.line("    pub struct BytesRef<'a>(pub &'a [u8]);");
    w.blank();
    w.line("    impl Serialize for BytesRef<'_> {");
    w.line("        fn serialize<CddlcS: Serializer>(&self, s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.line("            serialize(self.0, s)");
    w.line("        }");
    w.line("    }");
    w.blank();
    w.line("    /// A byte string owned after deserializing.");
    w.line("    pub struct Bytes(pub Vec<u8>);");
    w.blank();
    w.line("    impl<'de> Deserialize<'de> for Bytes {");
    w.line("        fn deserialize<CddlcD: Deserializer<'de>>(d: CddlcD) -> Result<Self, CddlcD::Error> {");
    w.line("            deserialize(d).map(Bytes)");
    w.line("        }");
    w.line("    }");
    w.blank();
    w.line("    /// `Option<bstr>`.");
    w.line("    pub mod option {");
    w.line("        use serde::{Deserialize, Deserializer, Serializer};");
    w.blank();
    w.line("        pub fn serialize<CddlcS: Serializer>(v: &Option<Vec<u8>>, s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.line("            match v {");
    w.line("                Some(bytes) => s.serialize_some(&super::BytesRef(bytes)),");
    w.line("                None => s.serialize_none(),");
    w.line("            }");
    w.line("        }");
    w.blank();
    w.line("        pub fn deserialize<'de, CddlcD: Deserializer<'de>>(d: CddlcD) -> Result<Option<Vec<u8>>, CddlcD::Error> {");
    w.line("            Ok(Option::<super::Bytes>::deserialize(d)?.map(|b| b.0))");
    w.line("        }");
    w.line("    }");
    w.blank();
    w.line("    /// `[* bstr]`.");
    w.line("    pub mod vec {");
    w.line("        use serde::{Deserialize, Deserializer, Serializer};");
    w.blank();
    w.line("        pub fn serialize<CddlcS: Serializer>(v: &[Vec<u8>], s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.line("            s.collect_seq(v.iter().map(|b| super::BytesRef(b)))");
    w.line("        }");
    w.blank();
    w.line("        pub fn deserialize<'de, CddlcD: Deserializer<'de>>(d: CddlcD) -> Result<Vec<Vec<u8>>, CddlcD::Error> {");
    w.line(
        "            Ok(Vec::<super::Bytes>::deserialize(d)?.into_iter().map(|b| b.0).collect())",
    );
    w.line("        }");
    w.line("    }");
    w.blank();
    w.line("    /// `Option<[* bstr]>`.");
    w.line("    pub mod vec_option {");
    w.line("        use serde::{Deserialize, Deserializer, Serialize, Serializer};");
    w.blank();
    w.line("        struct Seq<'a>(&'a [Vec<u8>]);");
    w.blank();
    w.line("        impl Serialize for Seq<'_> {");
    w.line("            fn serialize<CddlcS: Serializer>(&self, s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.line("                super::vec::serialize(self.0, s)");
    w.line("            }");
    w.line("        }");
    w.blank();
    w.line("        pub fn serialize<CddlcS: Serializer>(v: &Option<Vec<Vec<u8>>>, s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.line("            match v {");
    w.line("                Some(items) => s.serialize_some(&Seq(items)),");
    w.line("                None => s.serialize_none(),");
    w.line("            }");
    w.line("        }");
    w.blank();
    w.line("        pub fn deserialize<'de, CddlcD: Deserializer<'de>>(d: CddlcD) -> Result<Option<Vec<Vec<u8>>>, CddlcD::Error> {");
    w.line("            let v = Option::<Vec<super::Bytes>>::deserialize(d)?;");
    w.line("            Ok(v.map(|items| items.into_iter().map(|b| b.0).collect()))");
    w.line("        }");
    w.line("    }");
    w.line("}");

    if module_has_optional_null(module) {
        w.blank();
        for line in PRESENT_NULL_HELPER.lines() {
            w.line(line);
        }
    }

    for (_, def) in &module.types {
        w.blank();
        match def {
            TypeDef::Struct(s) => emit_struct_json(&mut w, s, opts, module),
            TypeDef::Enum(e) => emit_enum_json(&mut w, e, opts, module),
            TypeDef::Array(a) => emit_array_json(&mut w, a, opts, module),
            TypeDef::Alias(a) => emit_alias_json(&mut w, a, opts),
            TypeDef::Map(m) => emit_map_json(&mut w, m, opts),
        }
    }

    w.finish()
}

fn is_bytes_type(ty: &TypeRef) -> bool {
    matches!(ty, TypeRef::Primitive(Primitive::Bstr))
}

/// How a type holds byte strings, for the `base64url_serde` helpers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ByteShape {
    /// One `bstr`.
    One,
    /// An array of them, `[* bstr]`.
    Many,
}

/// Whether `ty` is a byte string, directly or through plain aliases, or an array of them.
/// A constrained or tagged `bstr` alias is a newtype that serializes itself, so it is `None`.
fn byte_shape(ty: &TypeRef, module: &IrModule) -> Option<ByteShape> {
    match ty {
        TypeRef::Primitive(Primitive::Bstr) => Some(ByteShape::One),
        TypeRef::Tagged(_, inner) => byte_shape(inner, module),
        TypeRef::Named(n) => match module.get(n) {
            Some(TypeDef::Alias(a)) if a.constraints.is_empty() && a.tagged.is_none() => {
                byte_shape(&a.ty, module)
            }
            Some(TypeDef::Array(a)) if byte_shape(&a.element, module) == Some(ByteShape::One) => {
                Some(ByteShape::Many)
            }
            _ => None,
        },
        _ => None,
    }
}

/// The `with` module for a byte-string member of `shape` and occurrence `occ`, and whether
/// it needs `default` (an `Option` with `with` loses serde's implicit default).
fn bytes_with(shape: ByteShape, occ: &Occurrence) -> (&'static str, bool) {
    let optional = matches!(occ, Occurrence::Optional);
    let repeated = matches!(
        occ,
        Occurrence::ZeroOrMore { .. } | Occurrence::OneOrMore { .. } | Occurrence::Bounded { .. }
    );
    match (shape, optional, repeated) {
        (ByteShape::One, true, _) => ("base64url_serde::option", true),
        (ByteShape::One, false, false) => ("base64url_serde", false),
        (ByteShape::One, false, true) | (ByteShape::Many, false, false) => {
            ("base64url_serde::vec", false)
        }
        (ByteShape::Many, true, _) => ("base64url_serde::vec_option", true),
        (ByteShape::Many, false, true) => ("base64url_serde::vec", false),
    }
}

/// Decodes an optional `null` member (`? gone: null`) that is present as `Some(())`.
/// Serde's own `Option` reads `null` as `None`, the same as an absent member;
/// `#[serde(default)]` keeps absent members `None`.
const PRESENT_NULL_HELPER: &str = r#"/// A present `null` member decodes as `Some(())`; an absent one stays `None`.
fn present_null<'de, CddlcD: serde::Deserializer<'de>>(d: CddlcD) -> Result<Option<()>, CddlcD::Error> {
    <()>::deserialize(d).map(Some)
}"#;

/// Whether a member is optional and typed `null` / `undefined` (a Rust `Option<()>`).
fn is_optional_null(ty: &TypeRef, occ: &Occurrence) -> bool {
    matches!(occ, Occurrence::Optional)
        && matches!(
            ty,
            TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
        )
}

fn module_has_optional_null(module: &IrModule) -> bool {
    module.types.values().any(|def| match def {
        TypeDef::Struct(s) => s
            .fields
            .iter()
            .any(|f| is_optional_null(&f.ty, &f.occurrence)),
        _ => false,
    })
}

fn serde_field_attrs_json(
    fname_cddl: &str,
    fname_rust: &str,
    ty: &TypeRef,
    occ: &Occurrence,
    module: &IrModule,
) -> String {
    let mut attrs = Vec::new();
    // Rename if CDDL name differs from snake_case Rust name
    let cddl_snake = to_snake_case(fname_cddl);
    if fname_cddl != cddl_snake || fname_cddl != fname_rust {
        attrs.push(format!("rename = {:?}", fname_cddl));
    }
    // An array of a repeated group: its records' members inline (dgtlrift/cddlc#90).
    if let TypeRef::Named(n) = ty {
        if matches!(module.get(n), Some(TypeDef::Array(a)) if a.flat) {
            match occ {
                Occurrence::Optional => {
                    attrs.push(format!("with = \"{}_flat_option\"", to_snake_case(n)));
                    attrs.push("default".into());
                }
                _ => attrs.push(format!("with = \"{}_flat\"", to_snake_case(n))),
            }
        }
    }
    // Byte strings: base64url in JSON, native in CBOR (see `base64url_serde`).
    if let Some(shape) = byte_shape(ty, module) {
        let (with, default) = bytes_with(shape, occ);
        attrs.push(format!("with = {with:?}"));
        if default {
            // `with` disables serde's implicit default for `Option`, so an absent field
            // would fail to decode without `default`.
            attrs.push("default".into());
        }
    }
    // An optional `null` member: serde reads a present `null` into `None` for any
    // `Option`, so it would decode the same as an absent member (dgtlrift/cddlc#22).
    if is_optional_null(ty, occ) {
        attrs.push("default".into());
        attrs.push("deserialize_with = \"present_null\"".into());
    }
    // Skip None for optional
    if matches!(occ, Occurrence::Optional) {
        attrs.push("skip_serializing_if = \"Option::is_none\"".into());
    }
    if attrs.is_empty() {
        String::new()
    } else {
        format!("#[serde({})]", attrs.join(", "))
    }
}

/// Emit a zero-sized JSON marker type for a single-literal member: it serializes
/// as the literal and rejects any other value on decode. Struct fields such as
/// `type: "SimStart"` use it, which lets an untagged union of structs pick the
/// right variant instead of the first one whose shape fits.
fn emit_literal_marker_json(w: &mut IndentWriter, name: &str, lit: &LiteralValue) {
    let (value_ty, de_ty, value) = match lit {
        LiteralValue::Text(t) => ("&'static str", "String", format!("{t:?}")),
        LiteralValue::Uint(n) => ("u64", "u64", format!("{n}")),
        LiteralValue::Int(n) => ("i64", "i64", format!("{n}")),
        LiteralValue::Bool(b) => ("bool", "bool", b.to_string()),
        _ => return,
    };
    w.line(&format!("/// Always the literal `{value}`."));
    w.line("#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]");
    w.line(&format!("pub struct {name};"));
    w.blank();
    w.line(&format!("impl {name} {{"));
    w.indent();
    w.line("/// The literal value.");
    w.line(&format!("pub const VALUE: {value_ty} = {value};"));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("impl Serialize for {name} {{"));
    w.indent();
    w.line("fn serialize<CddlcS: serde::Serializer>(&self, s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.indent();
    w.line("Self::VALUE.serialize(s)");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("impl<'de> Deserialize<'de> for {name} {{"));
    w.indent();
    w.line("fn deserialize<CddlcD: serde::Deserializer<'de>>(d: CddlcD) -> Result<Self, CddlcD::Error> {");
    w.indent();
    w.line(&format!("let v = <{de_ty}>::deserialize(d)?;"));
    w.line("if v == Self::VALUE {");
    w.indent();
    w.line("Ok(Self)");
    w.dedent();
    w.line("} else {");
    w.indent();
    w.line("Err(serde::de::Error::custom(format!(\"expected {:?}, found {:?}\", Self::VALUE, v)))");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

fn emit_struct_json(w: &mut IndentWriter, s: &StructDef, opts: &CodegenOptions, module: &IrModule) {
    emit_doc(w, s.doc.as_deref());
    if s.deprecated {
        w.line("#[deprecated]");
    }

    let mut markers = Vec::new();
    let record = s.encoding == cddlc_ir::StructEncoding::Array;
    // A repeated member that needs items defaults to its fewest, so a default
    // value encodes (dgtlrift/cddlc#438): then `Default` is written out.
    let needs_items = s
        .fields
        .iter()
        .any(|f| cddlc_codegen::repeat_bounds(&f.occurrence).0 > 0);
    let default = if needs_items { "" } else { ", Default" };
    let several = !record && !s.more_rests.is_empty();
    if record {
        // A record is a JSON array: see `emit_record_json_impls`.
        w.line(&format!("#[derive(Debug, Clone, PartialEq{default})]"));
    } else {
        w.line(&format!(
            "#[derive(Debug, Clone, PartialEq{default}, Serialize, Deserialize)]"
        ));
        // A map has only the members its schema gives it (dgtlrift/cddlc#102).
        if s.rest.is_none() {
            w.line("#[serde(deny_unknown_fields)]");
        }
        // Several computed members: read and written through the map's
        // entries as they are, routed to each (dgtlrift/cddlc#136).
        if several {
            let raw = format!("{}Raw", to_pascal_case(&s.name));
            w.line(&format!("#[serde(try_from = \"{raw}\", into = \"{raw}\")]"));
        }
    }
    w.line(&format!("pub struct {} {{", to_pascal_case(&s.name)));
    w.indent();
    let mut field_types = Vec::new();
    let mut field_attrs = Vec::new();
    for f in &s.fields {
        emit_doc(w, f.doc.as_deref());
        let fname = field_ident(&f.name);
        let attrs = serde_field_attrs_json(
            &cddlc_codegen::field_key_json(&f.key),
            &fname,
            &f.ty,
            &f.occurrence,
            module,
        );
        if !attrs.is_empty() && !record {
            w.line(&attrs);
        }
        let ty_str = match field_literal(f) {
            Some(lit) => {
                let marker = marker_name(&s.name, &f.name, module);
                let ty = if f.occurrence.is_required() {
                    marker.clone()
                } else {
                    format!("Option<{marker}>")
                };
                markers.push((marker, lit.clone()));
                ty
            }
            None => member_type(&s.name, f, opts, module),
        };
        w.line(&format!("pub {fname}: {ty_str},"));
        field_types.push(ty_str);
        field_attrs.push(attrs);
    }
    let wire = several.then(|| wire_order_names(s, module));
    if let Some(names) = &wire {
        for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            if i == 0 {
                w.line("/// The map's other entries.");
            } else {
                w.line(&format!(
                    "/// Other entries {} doesn't take.",
                    field_ident(s.rest.as_ref().map_or("", |r| r.name.as_str()))
                ));
            }
            w.line(&format!(
                "pub {}: std::collections::BTreeMap<String, {}>,",
                field_ident(&r.name),
                typeref_to_rust(&r.val_ty, opts)
            ));
        }
        w.line("/// The order the other entries were decoded in; see `others`.");
        w.line(&format!(
            "pub {}: {},",
            names.field,
            wire_order_type(s, names, opts)
        ));
    } else if let Some(r) = &s.rest {
        // The other entries: every key no named member takes.
        w.line("/// The map's other entries.");
        w.line("#[serde(flatten)]");
        w.line(&format!(
            "pub {}: std::collections::BTreeMap<String, {}>,",
            field_ident(&r.name),
            typeref_to_rust(&r.val_ty, opts)
        ));
    }
    w.dedent();
    w.line("}");
    w.blank();
    if needs_items {
        w.line(&format!("impl Default for {} {{", to_pascal_case(&s.name)));
        w.indent();
        w.line("fn default() -> Self {");
        w.indent();
        w.line("Self {");
        w.indent();
        for f in &s.fields {
            let min = cddlc_codegen::repeat_bounds(&f.occurrence).0;
            let val = if min > 0 {
                format!("core::iter::repeat_with(Default::default).take({min}).collect()")
            } else {
                "Default::default()".to_owned()
            };
            w.line(&format!("{}: {val},", field_ident(&f.name)));
        }
        for r in s.rest.iter().chain(&s.more_rests) {
            w.line(&format!("{}: Default::default(),", field_ident(&r.name)));
        }
        if let Some(names) = &wire {
            w.line(&format!("{}: Default::default(),", names.field));
        }
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        w.blank();
    }
    if record {
        emit_record_json_impls(w, s, &field_types, module);
        w.blank();
    }
    if let Some(names) = &wire {
        emit_routed_json(w, s, &field_types, &field_attrs, names, opts);
        w.blank();
        emit_wire_order(w, s, names, opts);
        w.blank();
    }

    let type_name = to_pascal_case(&s.name);
    w.line(&format!("impl {type_name} {{"));
    w.indent();
    w.line("pub fn encode(&self) -> Vec<u8> {");
    w.indent();
    w.line("serde_json::to_vec(self).expect(\"encode\")");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("pub fn decode(data: &[u8]) -> Result<Self, serde_json::Error> {");
    w.indent();
    w.line("serde_json::from_slice(data)");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");

    for (marker, lit) in &markers {
        w.blank();
        emit_literal_marker_json(w, marker, lit);
    }
}

/// A JSON map with several computed members (dgtlrift/cddlc#136): serde reads
/// and writes it through `<Type>Raw`, its named members and its other
/// entries as they are. Reading routes each other entry, in the order it was
/// written, to the first computed member whose key's `.regexp` and `.size` it
/// meets and that has room for it; then each must have its fewest entries.
fn emit_routed_json(
    w: &mut IndentWriter,
    s: &StructDef,
    field_types: &[String],
    field_attrs: &[String],
    names: &WireOrderNames,
    opts: &CodegenOptions,
) {
    let ty = to_pascal_case(&s.name);
    let raw = format!("{ty}Raw");
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    w.line("#[derive(Serialize, Deserialize)]");
    w.line("#[doc(hidden)]");
    w.line(&format!("pub struct {raw} {{"));
    w.indent();
    for ((f, t), a) in s.fields.iter().zip(field_types).zip(field_attrs) {
        if !a.is_empty() {
            w.line(a);
        }
        w.line(&format!("{}: {t},", field_ident(&f.name)));
    }
    w.line("#[serde(flatten)]");
    w.line("cddlc_other: serde_json::Map<String, serde_json::Value>,");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("impl From<{ty}> for {raw} {{"));
    w.indent();
    w.line(&format!("fn from(v: {ty}) -> Self {{"));
    w.indent();
    w.line("let mut cddlc_other = serde_json::Map::new();");
    for r in &rests {
        w.line(&format!(
            "for (k, x) in v.{} {{ cddlc_other.insert(k, serde_json::to_value(x).expect(\"encode\")); }}",
            field_ident(&r.name)
        ));
    }
    let named: Vec<String> = s
        .fields
        .iter()
        .map(|f| {
            let n = field_ident(&f.name);
            format!("{n}: v.{n}")
        })
        .collect();
    let named = if named.is_empty() {
        String::new()
    } else {
        format!("{}, ", named.join(", "))
    };
    w.line(&format!("Self {{ {named}cddlc_other }}"));
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("impl TryFrom<{raw}> for {ty} {{"));
    w.indent();
    w.line("type Error = String;");
    w.line(&format!(
        "fn try_from(raw: {raw}) -> Result<Self, String> {{"
    ));
    w.indent();
    for (i, _) in rests.iter().enumerate() {
        w.line(&format!(
            "let mut {} = std::collections::BTreeMap::new();",
            rest_local(i)
        ));
    }
    w.line("let mut cddlc_order = Vec::new();");
    w.line("'entries: for (k, x) in raw.cddlc_other {");
    w.indent();
    let mut taken_all = false;
    for (i, r) in rests.iter().enumerate() {
        let local = rest_local(i);
        let mut conds: Vec<String> = Vec::new();
        if let (_, Some(max)) = cddlc_ir::member_bounds(&r.occurrence) {
            conds.push(format!("({local}.len() as u64) < {max}"));
        }
        conds.extend(
            r.key_constraints
                .iter()
                .filter_map(|c| cddlc_codegen::constraint_to_rust_check(c, "k.as_str()")),
        );
        // A member that takes any key takes the rest.
        let any_key = conds.is_empty();
        if !any_key {
            w.line(&format!("if {} {{", conds.join(" && ")));
            w.indent();
        }
        w.line("let held = k.clone();");
        w.line(&format!(
            "let val: {} = serde_json::from_value(x).map_err(|e| e.to_string())?;",
            typeref_to_rust(&r.val_ty, opts)
        ));
        w.line(&format!(
            "if {local}.insert(k, val).is_none() {{ cddlc_order.push({}::{}(held)); }}",
            names.key,
            to_pascal_case(&r.name)
        ));
        if any_key {
            taken_all = true;
            break;
        }
        w.line("continue 'entries;");
        w.dedent();
        w.line("}");
    }
    if !taken_all {
        w.line(&format!(
            "return Err(format!(\"no other members ({}) take {{k}}\"));",
            s.name
        ));
    }
    w.dedent();
    w.line("}");
    for (i, r) in rests.iter().enumerate() {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if min > 0 {
            w.line(&format!(
                "if ({}.len() as u64) < {min} {{ return Err(\"at least {min} entries for '{}' ({})\".into()); }}",
                rest_local(i),
                r.name,
                s.name
            ));
        }
    }
    let mut parts: Vec<String> = s
        .fields
        .iter()
        .map(|f| {
            let n = field_ident(&f.name);
            format!("{n}: raw.{n}")
        })
        .collect();
    for (i, r) in rests.iter().enumerate() {
        parts.push(format!("{}: {}", field_ident(&r.name), rest_local(i)));
    }
    parts.push(format!(
        "{}: {RUNTIME_MOD}::WireOrder(cddlc_order)",
        names.field
    ));
    w.line(&format!("Ok(Self {{ {} }})", parts.join(", ")));
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// serde writes a struct as a JSON object, so a record (RFC 8610 §3.4) gets
/// its own impls: an array of its members' values, in order, optional members
/// at the end left off when absent. Byte members go through a wrapper that
/// carries their base64url conversion.
fn emit_record_json_impls(
    w: &mut IndentWriter,
    s: &StructDef,
    field_types: &[String],
    module: &IrModule,
) {
    let ty = to_pascal_case(&s.name);
    // Per member: (field, element type to read, wrapper type if any).
    let mut members = Vec::new();
    for (f, ty_str) in s.fields.iter().zip(field_types) {
        let inner = if f.occurrence.is_required() {
            ty_str.clone()
        } else if f.occurrence.is_repeated() {
            // A repeated member's items, each read on its own (dgtlrift/cddlc#134).
            ty_str
                .strip_prefix("Vec<")
                .and_then(|t| t.strip_suffix('>'))
                .unwrap_or(ty_str)
                .to_owned()
        } else {
            ty_str
                .strip_prefix("Option<")
                .and_then(|t| t.strip_suffix('>'))
                .unwrap_or(ty_str)
                .to_owned()
        };
        let wrapper = byte_shape(&f.ty, module).map(|shape| {
            let (with, _) = bytes_with(shape, &Occurrence::Required);
            let name = format!("{ty}{}Json", to_pascal_case(&f.name));
            w.line("#[derive(Serialize, Deserialize)]");
            w.line(&format!(
                "struct {name}(#[serde(with = {with:?})] {inner});"
            ));
            name
        });
        members.push((f, inner, wrapper));
    }
    let required = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count();

    if cddlc_codegen::record_backtracks(s) {
        emit_record_json_matched(w, s, &ty, &members, required, module);
        return;
    }

    w.line(&format!("impl Serialize for {ty} {{"));
    w.indent();
    w.line("fn serialize<CddlcS: serde::Serializer>(&self, serializer: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.indent();
    let repeated = cddlc_codegen::record_repeated(s);
    let has_optional = required < s.fields.len() && repeated.is_none();
    if let Some(ri) = repeated {
        w.line("use serde::ser::{Error as _, SerializeSeq};");
        w.line(&format!(
            "let n = self.{}.len();",
            field_ident(&s.fields[ri].name)
        ));
        emit_repeat_check_json(w, s, &s.fields[ri], "n", "CddlcS::Error");
        w.line(&format!("let len = {required}usize + n;"));
    } else if has_optional {
        w.line("use serde::ser::{Error as _, SerializeSeq};");
        w.line(&format!("let mut len = {required}usize;"));
        w.line("let mut gap = false;");
    } else {
        w.line("use serde::ser::SerializeSeq;");
        w.line(&format!("let len = {required}usize;"));
    }
    for (f, _, _) in members
        .iter()
        .filter(|(f, _, _)| matches!(f.occurrence, Occurrence::Optional))
    {
        w.line(&format!("if self.{}.is_some() {{", field_ident(&f.name)));
        w.indent();
        w.line(&format!(
            "if gap {{ return Err(CddlcS::Error::custom(\"{}: '{}' is set but an optional member before it isn't\")); }}",
            s.name, f.name
        ));
        w.line("len += 1;");
        w.dedent();
        w.line("} else { gap = true; }");
    }
    if has_optional {
        w.line("let _ = gap;");
    }
    w.line("let mut seq = serializer.serialize_seq(Some(len))?;");
    for (f, _, wrapper) in &members {
        let access = format!("self.{}", field_ident(&f.name));
        let elem = |v: &str| match wrapper {
            Some(wr) => format!("&{wr}({v}.clone())"),
            None => v.to_owned(),
        };
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "for v in &{access} {{ seq.serialize_element({})?; }}",
                elem("v")
            ));
        } else if f.occurrence.is_required() {
            let v = match wrapper {
                Some(wr) => format!("&{wr}({access}.clone())"),
                None => format!("&{access}"),
            };
            w.line(&format!("seq.serialize_element({v})?;"));
        } else {
            w.line(&format!(
                "if let Some(v) = &{access} {{ seq.serialize_element({})?; }}",
                elem("v")
            ));
        }
    }
    w.line("seq.end()");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!("impl<'de> Deserialize<'de> for {ty} {{"));
    w.indent();
    w.line("fn deserialize<CddlcD: serde::Deserializer<'de>>(deserializer: CddlcD) -> Result<Self, CddlcD::Error> {");
    w.indent();
    w.line("struct CddlcVisitor;");
    w.line("impl<'de> serde::de::Visitor<'de> for CddlcVisitor {");
    w.indent();
    w.line(&format!("type Value = {ty};"));
    w.line("fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {");
    w.indent();
    w.line(&format!("f.write_str(\"the record {}, an array\")", s.name));
    w.dedent();
    w.line("}");
    w.line("fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {");
    w.indent();
    w.line("use serde::de::Error as _;");
    // One optional member before required ones: the item count says whether
    // it's there, so read the items first (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);
    let middle = before.is_some();
    let threshold = |f: &FieldDef| -> usize {
        let i = s.fields.iter().position(|x| x.name == f.name).unwrap_or(0);
        required + before.as_ref().map_or(0, |b| b[i])
    };
    if middle || repeated.is_some() {
        // A format that knows the length (CBOR's definite arrays) says it
        // up front; read the items in order.
        w.line("if let Some(n) = seq.size_hint() {");
        w.indent();
        if let Some(ri) = repeated {
            emit_reps_json(w, s, &s.fields[ri], required);
        }
        for (f, inner, wrapper) in &members {
            let local = field_ident(&f.name);
            let (read_ty, unwrap) = match wrapper {
                Some(wr) => (wr.clone(), ".map(|w| w.0)"),
                None => (inner.clone(), ""),
            };
            let take = format!(
                "seq.next_element::<{read_ty}>()?{unwrap}.ok_or_else(|| A::Error::custom(\"{}: missing item '{}'\"))?",
                s.name, f.name
            );
            if f.occurrence.is_repeated() {
                w.line(&format!("let mut {local} = Vec::new();"));
                w.line(&format!("for _ in 0..reps {{ {local}.push({take}); }}"));
            } else if f.occurrence.is_required() {
                w.line(&format!("let {local} = {take};"));
            } else {
                w.line(&format!(
                    "let {local} = if n > {} {{ Some({take}) }} else {{ None }};",
                    threshold(f)
                ));
            }
        }
        w.line(&format!(
            "if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {{ return Err(A::Error::custom(\"{}: too many items\")); }}",
            s.name
        ));
        let names: Vec<_> = s.fields.iter().map(|f| field_ident(&f.name)).collect();
        w.line(&format!("return Ok({ty} {{ {} }});", names.join(", ")));
        w.dedent();
        w.line("}");
        // Otherwise (JSON) read the items first, then count them.
        w.line("let mut items = Vec::new();");
        w.line("while let Some(v) = seq.next_element::<serde_json::Value>()? { items.push(v); }");
        w.line("let n = items.len();");
        if let Some(ri) = repeated {
            emit_reps_json(w, s, &s.fields[ri], required);
        }
        w.line("let mut items = items.into_iter();");
        for (f, inner, wrapper) in &members {
            let local = field_ident(&f.name);
            let (read_ty, unwrap) = match wrapper {
                Some(wr) => (wr.clone(), ".0"),
                None => (inner.clone(), ""),
            };
            let take = format!(
                "serde_json::from_value::<{read_ty}>(items.next().ok_or_else(|| A::Error::custom(\"{}: missing item '{}'\"))?).map_err(A::Error::custom)?{unwrap}",
                s.name, f.name
            );
            if f.occurrence.is_repeated() {
                w.line(&format!("let mut {local} = Vec::new();"));
                w.line(&format!("for _ in 0..reps {{ {local}.push({take}); }}"));
            } else if f.occurrence.is_required() {
                w.line(&format!("let {local} = {take};"));
            } else {
                w.line(&format!(
                    "let {local} = if n > {} {{ Some({take}) }} else {{ None }};",
                    threshold(f)
                ));
            }
        }
        w.line(&format!(
            "if items.next().is_some() {{ return Err(A::Error::custom(\"{}: too many items\")); }}",
            s.name
        ));
        let names: Vec<_> = s.fields.iter().map(|f| field_ident(&f.name)).collect();
        w.line(&format!("Ok({ty} {{ {} }})", names.join(", ")));
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        w.line("deserializer.deserialize_seq(CddlcVisitor)");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        return;
    }
    for (f, inner, wrapper) in &members {
        let local = field_ident(&f.name);
        let (read_ty, unwrap) = match wrapper {
            Some(wr) => (wr.clone(), ".map(|w| w.0)"),
            None => (inner.clone(), ""),
        };
        if f.occurrence.is_required() {
            w.line(&format!(
                "let {local} = seq.next_element::<{read_ty}>()?{unwrap}.ok_or_else(|| A::Error::custom(\"{}: missing item '{}'\"))?;",
                s.name, f.name
            ));
        } else {
            w.line(&format!(
                "let {local} = seq.next_element::<{read_ty}>()?{unwrap};"
            ));
        }
    }
    w.line("if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {");
    w.indent();
    w.line(&format!(
        "return Err(A::Error::custom(\"{}: too many items\"));",
        s.name
    ));
    w.dedent();
    w.line("}");
    let names: Vec<_> = s.fields.iter().map(|f| field_ident(&f.name)).collect();
    w.line(&format!("Ok({ty} {{ {} }})", names.join(", ")));
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.line("deserializer.deserialize_seq(CddlcVisitor)");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// A record matched by type in JSON (dgtlrift/cddlc#134): written as the
/// members' items in order; read into a list of values first, then matched
/// with `cddlc_match`, an item fitting a member when it reads as the member's
/// type and meets its controls.
fn emit_record_json_matched(
    w: &mut IndentWriter,
    s: &StructDef,
    ty: &str,
    members: &[(&FieldDef, String, Option<String>)],
    required: usize,
    module: &IrModule,
) {
    w.line(&format!("impl Serialize for {ty} {{"));
    w.indent();
    w.line("fn serialize<CddlcS: serde::Serializer>(&self, serializer: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
    w.indent();
    w.line("#[allow(unused_imports)]");
    w.line("use serde::ser::{Error as _, SerializeSeq};");
    w.line(&format!("let mut len = {required}usize;"));
    for (f, _, _) in members {
        let fname = field_ident(&f.name);
        if f.occurrence.is_repeated() {
            w.line("{");
            w.indent();
            w.line(&format!("let n = self.{fname}.len();"));
            emit_repeat_check_json(w, s, f, "n", "CddlcS::Error");
            w.line("len += n;");
            w.dedent();
            w.line("}");
        } else if !f.occurrence.is_required() {
            w.line(&format!("if self.{fname}.is_some() {{ len += 1; }}"));
        }
    }
    w.line("let mut seq = serializer.serialize_seq(Some(len))?;");
    for (f, _, wrapper) in members {
        let access = format!("self.{}", field_ident(&f.name));
        let elem = |v: &str| match wrapper {
            Some(wr) => format!("&{wr}({v}.clone())"),
            None => v.to_owned(),
        };
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "for v in &{access} {{ seq.serialize_element({})?; }}",
                elem("v")
            ));
        } else if f.occurrence.is_required() {
            let v = match wrapper {
                Some(wr) => format!("&{wr}({access}.clone())"),
                None => format!("&{access}"),
            };
            w.line(&format!("seq.serialize_element({v})?;"));
        } else {
            w.line(&format!(
                "if let Some(v) = &{access} {{ seq.serialize_element({})?; }}",
                elem("v")
            ));
        }
    }
    w.line("seq.end()");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!("impl<'de> Deserialize<'de> for {ty} {{"));
    w.indent();
    w.line("fn deserialize<CddlcD: serde::Deserializer<'de>>(deserializer: CddlcD) -> Result<Self, CddlcD::Error> {");
    w.indent();
    w.line("struct CddlcVisitor;");
    w.line("impl<'de> serde::de::Visitor<'de> for CddlcVisitor {");
    w.indent();
    w.line(&format!("type Value = {ty};"));
    w.line("fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {");
    w.indent();
    w.line(&format!("f.write_str(\"the record {}, an array\")", s.name));
    w.dedent();
    w.line("}");
    w.line("fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {");
    w.indent();
    w.line("use serde::de::Error as _;");
    w.line("let mut items = Vec::new();");
    w.line("while let Some(v) = seq.next_element::<serde_json::Value>()? { items.push(v); }");
    w.line("let n = items.len() as u64;");
    w.line(&format!("let mut counts = [0u64; {}];", s.fields.len()));
    w.line("let matched = {");
    w.indent();
    w.line("let mut fit = |m: usize, i: u64| -> bool {");
    w.indent();
    w.line("let item = &items[i as usize];");
    w.line("match m {");
    w.indent();
    for (k, (f, inner, wrapper)) in members.iter().enumerate() {
        let (read_ty, unwrap) = match wrapper {
            Some(wr) => (wr.clone(), ".0"),
            None => (inner.clone(), ""),
        };
        // A literal member is a marker type, whose `Deserialize` takes only
        // its literal: nothing more to check (rfc9171's `version: 7`).
        let checks: Vec<String> = if field_literal(f).is_some() {
            Vec::new()
        } else {
            f.constraints
                .iter()
                .filter_map(|c| {
                    constraint_to_rust_check(c, &checked_value(&f.ty, "val", Some(module)))
                })
                .collect()
        };
        let ok = match checks.as_slice() {
            [] => "let _ = val; true".to_owned(),
            [one] => one.clone(),
            many => many
                .iter()
                .map(|c| format!("({c})"))
                .collect::<Vec<_>>()
                .join(" && "),
        };
        w.line(&format!(
            "{k} => serde_json::from_value::<{read_ty}>(item.clone()).map(|v| {{ let val = v{unwrap}; {ok} }}).unwrap_or(false),"
        ));
    }
    w.line("_ => false,");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("};");
    w.line(&format!(
        "cddlc_match(&{}, n, &mut fit, &mut counts)",
        match_bounds_literal(s)
    ));
    w.dedent();
    w.line("};");
    w.line("if let Err(at) = matched {");
    w.indent();
    w.line(&format!(
        "if at >= n {{ return Err(A::Error::custom(\"{}: too few items\")); }}",
        s.name
    ));
    w.line(&format!(
        "return Err(A::Error::custom(\"{}: an item no member takes\"));",
        s.name
    ));
    w.dedent();
    w.line("}");
    w.line("let mut items = items.into_iter();");
    for (k, (f, inner, wrapper)) in members.iter().enumerate() {
        let local = field_ident(&f.name);
        let (read_ty, unwrap) = match wrapper {
            Some(wr) => (wr.clone(), ".0"),
            None => (inner.clone(), ""),
        };
        let take = format!(
            "serde_json::from_value::<{read_ty}>(items.next().ok_or_else(|| A::Error::custom(\"{}: missing item '{}'\"))?).map_err(A::Error::custom)?{unwrap}",
            s.name, f.name
        );
        if f.occurrence.is_repeated() {
            w.line(&format!("let mut {local} = Vec::new();"));
            w.line(&format!(
                "for _ in 0..counts[{k}] {{ {local}.push({take}); }}"
            ));
        } else if f.occurrence.is_required() {
            w.line(&format!("let {local} = {take};"));
        } else {
            w.line(&format!(
                "let {local} = if counts[{k}] == 1 {{ Some({take}) }} else {{ None }};"
            ));
        }
    }
    let names: Vec<_> = s.fields.iter().map(|f| field_ident(&f.name)).collect();
    w.line(&format!("Ok({ty} {{ {} }})", names.join(", ")));
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.line("deserializer.deserialize_seq(CddlcVisitor)");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// Fails unless a repeated member's item count, `n`, is within its bounds
/// (a serde error type, `err`).
fn emit_repeat_check_json(w: &mut IndentWriter, s: &StructDef, f: &FieldDef, n: &str, err: &str) {
    let (min, max) = cddlc_codegen::repeat_bounds(&f.occurrence);
    if min > 0 {
        w.line(&format!(
            "if {n} < {min} {{ return Err({err}::custom(\"{}: '{}' needs at least {min} items\")); }}",
            s.name, f.name
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if {n} > {max} {{ return Err({err}::custom(\"{}: '{}' has more than {max} items\")); }}",
            s.name, f.name
        ));
    }
}

/// The repeated member's item count, `reps`, from the array's, `n`.
fn emit_reps_json(w: &mut IndentWriter, s: &StructDef, f: &FieldDef, required: usize) {
    w.line(&format!(
        "let reps = n.checked_sub({required}).ok_or_else(|| A::Error::custom(\"{}: too few items\"))?;",
        s.name
    ));
    emit_repeat_check_json(w, s, f, "reps", "A::Error");
}

fn emit_enum_json(w: &mut IndentWriter, e: &EnumDef, _opts: &CodegenOptions, module: &IrModule) {
    emit_doc(w, e.doc.as_deref());
    if e.deprecated {
        w.line("#[deprecated]");
    }

    let type_name = to_pascal_case(&e.name);

    // All string literals (and nulls) → a plain unit enum renamed to the literals.
    // Anything else → untagged, with literal variants carried by marker types.
    let unit_like = |v: &EnumVariant| {
        matches!(&v.ty, TypeRef::Primitive(Primitive::Null)) || text_literal(v).is_some()
    };
    let all_unit = e.variants.iter().all(unit_like);

    if all_unit {
        w.line(&format!(
            "#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize{})]",
            ord_derives_json(e)
        ));
        w.line(&format!("pub enum {type_name} {{"));
        w.indent();
        for (i, v) in e.variants.iter().enumerate() {
            let vname = to_pascal_case(&v.name);
            if i == 0 {
                w.line("#[default]");
            }
            w.line(&format!("#[serde(rename = {:?})]", variant_str(v)));
            w.line(&format!("{vname},"));
        }
        w.dedent();
        w.line("}");
    } else {
        let mut markers = Vec::new();
        w.line(&format!(
            "#[derive(Debug, Clone, PartialEq, Serialize, Deserialize{})]",
            ord_derives_json(e)
        ));
        w.line("#[serde(untagged)]");
        w.line(&format!("pub enum {type_name} {{"));
        w.indent();
        let mut default_expr = None;
        let chosen = default_variant(e, module).map(|v| v.name.clone());
        for v in &e.variants {
            let vname = to_pascal_case(&v.name);
            // Text and integer literals are marker types that serialize as, and only
            // accept, their literal (an integer variant holding a `u64` would take
            // any number, so every value decoded as the first one; dgtlrift/cddlc#63).
            let literal = text_literal(v)
                .map(|t| LiteralValue::Text(t.to_owned()))
                .or_else(|| int_literal(v).cloned());
            let (line, default) = if let Some(lit) = literal {
                let marker = marker_name(&e.name, &v.name, module);
                markers.push((marker.clone(), lit));
                (
                    format!("{vname}({marker}),"),
                    format!("{type_name}::{vname}({marker})"),
                )
            } else {
                match &v.ty {
                    // A named `null` too (`sign_info_req = null`, RFC 9594): a
                    // unit variant takes the null a CBOR decoder reads as
                    // none, which a `()` in an untagged enum doesn't.
                    TypeRef::Primitive(Primitive::Null) => {
                        (format!("{vname},"), format!("{type_name}::{vname}"))
                    }
                    TypeRef::Named(n)
                        if matches!(
                            module.get(n),
                            Some(TypeDef::Alias(a))
                                if a.tagged.is_none()
                                    && matches!(a.ty, TypeRef::Primitive(Primitive::Null))
                        ) =>
                    {
                        (format!("{vname},"), format!("{type_name}::{vname}"))
                    }
                    TypeRef::Primitive(p) => {
                        let rt = primitive_to_rust(p, false);
                        let di = match p {
                            Primitive::Uint => "0u64".to_owned(),
                            Primitive::Int => int_variant_value(v),
                            Primitive::Bool => "false".to_owned(),
                            Primitive::Tstr => "String::new()".to_owned(),
                            Primitive::Bstr => "Vec::new()".to_owned(),
                            _ => "Default::default()".to_owned(),
                        };
                        let attr = match byte_shape(&v.ty, module) {
                            Some(shape) => format!(
                                "#[serde(with = {:?})] ",
                                bytes_with(shape, &Occurrence::Required).0
                            ),
                            None => String::new(),
                        };
                        (
                            format!("{vname}({attr}{rt}),"),
                            format!("{type_name}::{vname}({di})"),
                        )
                    }
                    TypeRef::Named(n) => {
                        let tn = to_pascal_case(n);
                        let attr = match byte_shape(&v.ty, module) {
                            Some(shape) => format!(
                                "#[serde(with = {:?})] ",
                                bytes_with(shape, &Occurrence::Required).0
                            ),
                            None => String::new(),
                        };
                        if is_boxed(&e.name, &v.ty, module) {
                            (
                                format!("{vname}({attr}Box<{tn}>),"),
                                format!("{type_name}::{vname}(Box::new({tn}::default()))"),
                            )
                        } else {
                            (
                                format!("{vname}({attr}{tn}),"),
                                format!("{type_name}::{vname}({tn}::default())"),
                            )
                        }
                    }
                    _ => (format!("{vname},"), format!("{type_name}::{vname}")),
                }
            };
            w.line(&line);
            if chosen.as_ref() == Some(&v.name) {
                default_expr = Some(default);
            }
        }
        w.dedent();
        w.line("}");

        if let Some(di) = default_expr {
            w.blank();
            w.line(&format!("impl Default for {type_name} {{"));
            w.indent();
            w.line("fn default() -> Self {");
            w.indent();
            w.line(&di);
            w.dedent();
            w.line("}");
            w.dedent();
            w.line("}");
        }
        for (marker, lit) in &markers {
            w.blank();
            emit_literal_marker_json(w, marker, lit);
        }
    }

    w.blank();
    w.line(&format!("impl {type_name} {{"));
    w.indent();
    w.line("pub fn encode(&self) -> Vec<u8> {");
    w.indent();
    w.line("serde_json::to_vec(self).expect(\"encode\")");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("pub fn decode(data: &[u8]) -> Result<Self, serde_json::Error> {");
    w.indent();
    w.line("serde_json::from_slice(data)");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

fn emit_array_json(w: &mut IndentWriter, a: &ArrayDef, opts: &CodegenOptions, module: &IrModule) {
    emit_doc(w, a.doc.as_deref());
    if a.deprecated {
        w.line("#[deprecated]");
    }

    let type_name = to_pascal_case(&a.name);
    let elem_ty = typeref_to_rust(&a.element, opts);
    let bytes = byte_shape(&a.element, module) == Some(ByteShape::One);
    if let Some(TypeDef::Struct(rec)) = match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => module.get(n),
        _ => None,
    } {
        emit_flat_array_json(w, a, &elem_ty, rec.fields.len());
        return;
    }

    w.line(&format!("pub type {type_name} = Vec<{elem_ty}>;"));
    w.blank();
    w.line(&format!(
        "pub fn encode_{type_name}(val: &{type_name}) -> Vec<u8> {{"
    ));
    w.indent();
    if bytes {
        w.line("let items: Vec<_> = val.iter().map(|b| base64url_serde::BytesRef(b)).collect();");
        w.line("serde_json::to_vec(&items).expect(\"encode\")");
    } else {
        w.line("serde_json::to_vec(val).expect(\"encode\")");
    }
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "pub fn decode_{type_name}(data: &[u8]) -> Result<{type_name}, serde_json::Error> {{"
    ));
    w.indent();
    if bytes {
        w.line("let items: Vec<base64url_serde::Bytes> = serde_json::from_slice(data)?;");
        w.line("Ok(items.into_iter().map(|b| b.0).collect())");
    } else {
        w.line("serde_json::from_slice(data)");
    }
    w.dedent();
    w.line("}");
}

/// An array of a repeated group in JSON: its records' members, inline, in one
/// array (dgtlrift/cddlc#90). `<name>_flat` (and `<name>_flat_option`) are serde
/// `with` modules, for the array itself and for a member that holds one.
fn emit_flat_array_json(w: &mut IndentWriter, a: &ArrayDef, elem_ty: &str, width: usize) {
    let type_name = to_pascal_case(&a.name);
    let snake = to_snake_case(&a.name);
    w.line(&format!("pub type {type_name} = Vec<{elem_ty}>;"));
    w.blank();
    w.line(&format!(
        "/// `{type_name}` in JSON: each `{elem_ty}`'s {width} members, inline, in one array."
    ));
    w.line(&format!("pub mod {snake}_flat {{"));
    w.indent();
    w.line("use super::*;");
    w.line(&format!("pub fn serialize<CddlcS: serde::Serializer>(val: &[{elem_ty}], s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {{"));
    w.indent();
    w.line("use serde::ser::Error as _;");
    w.line("let mut items = Vec::new();");
    w.line("for item in val {");
    w.indent();
    w.line("match serde_json::to_value(item).map_err(CddlcS::Error::custom)? {");
    w.line("    serde_json::Value::Array(m) => items.extend(m),");
    w.line(&format!(
        "    _ => return Err(CddlcS::Error::custom(\"{}: a record that isn't an array\")),",
        a.name
    ));
    w.line("}");
    w.dedent();
    w.line("}");
    w.line("serde::Serialize::serialize(&items, s)");
    w.dedent();
    w.line("}");
    w.line(&format!("pub fn deserialize<'de, CddlcD: serde::Deserializer<'de>>(d: CddlcD) -> Result<Vec<{elem_ty}>, CddlcD::Error> {{"));
    w.indent();
    w.line("use serde::de::Error as _;");
    w.line("let items = <Vec<serde_json::Value> as serde::Deserialize>::deserialize(d)?;");
    w.line(&format!("if items.len() % {width} != 0 {{ return Err(CddlcD::Error::custom(\"{}: a partial group\")); }}", a.name));
    w.line(&format!(
        "items.chunks({width}).map(|c| serde_json::from_value(serde_json::Value::Array(c.to_vec())).map_err(CddlcD::Error::custom)).collect()"
    ));
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("/// An optional member holding a `{type_name}`."));
    w.line("#[allow(dead_code)]");
    w.line(&format!("pub mod {snake}_flat_option {{"));
    w.indent();
    w.line("use super::*;");
    w.line(&format!("pub fn serialize<CddlcS: serde::Serializer>(val: &Option<Vec<{elem_ty}>>, s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {{"));
    w.line(&format!("    match val {{ Some(v) => super::{snake}_flat::serialize(v, s), None => s.serialize_none() }}"));
    w.line("}");
    w.line(&format!("pub fn deserialize<'de, CddlcD: serde::Deserializer<'de>>(d: CddlcD) -> Result<Option<Vec<{elem_ty}>>, CddlcD::Error> {{"));
    w.indent();
    w.line(&format!("struct CddlcFlat(Vec<{elem_ty}>);"));
    w.line("impl<'de> serde::Deserialize<'de> for CddlcFlat {");
    w.line(&format!("    fn deserialize<CddlcD2: serde::Deserializer<'de>>(d: CddlcD2) -> Result<Self, CddlcD2::Error> {{ super::{snake}_flat::deserialize(d).map(CddlcFlat) }}"));
    w.line("}");
    w.line("Ok(<Option<CddlcFlat> as serde::Deserialize>::deserialize(d)?.map(|w| w.0))");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "pub fn encode_{type_name}(val: &{type_name}) -> Vec<u8> {{"
    ));
    w.line("    let mut out = Vec::new();");
    w.line(&format!("    {snake}_flat::serialize(val, &mut serde_json::Serializer::new(&mut out)).expect(\"encode\");"));
    w.line("    out");
    w.line("}");
    w.blank();
    w.line(&format!(
        "pub fn decode_{type_name}(data: &[u8]) -> Result<{type_name}, serde_json::Error> {{"
    ));
    w.line("    let mut de = serde_json::Deserializer::from_slice(data);");
    w.line(&format!(
        "    let val = {snake}_flat::deserialize(&mut de)?;"
    ));
    w.line("    de.end()?;");
    w.line("    Ok(val)");
    w.line("}");
}

fn emit_alias_json(w: &mut IndentWriter, a: &AliasDef, opts: &CodegenOptions) {
    emit_doc(w, a.doc.as_deref());
    if a.deprecated {
        w.line("#[deprecated]");
    }

    let type_name = to_pascal_case(&a.name);
    let inner_ty = typeref_to_rust(&a.ty, opts);
    let is_bytes = is_bytes_type(&a.ty);

    // Simple alias without constraints or tag
    if a.constraints.is_empty() && a.tagged.is_none() {
        w.line(&format!("pub type {type_name} = {inner_ty};"));
        w.blank();
        w.line(&format!(
            "pub fn encode_{type_name}(val: &{type_name}) -> Vec<u8> {{"
        ));
        w.indent();
        if is_bytes {
            w.line("use base64::Engine;");
            w.line("let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(val);");
            w.line("serde_json::to_vec(&encoded).expect(\"encode\")");
        } else {
            w.line("serde_json::to_vec(val).expect(\"encode\")");
        }
        w.dedent();
        w.line("}");
        w.blank();
        w.line(&format!(
            "pub fn decode_{type_name}(data: &[u8]) -> Result<{type_name}, serde_json::Error> {{"
        ));
        w.indent();
        if is_bytes {
            w.line("use base64::Engine;");
            w.line("let s: String = serde_json::from_slice(data)?;");
            w.line("base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&s)");
            w.line(
                "    .map_err(|e| <serde_json::Error as serde::de::Error>::custom(e.to_string()))",
            );
        } else {
            w.line("serde_json::from_slice(data)");
        }
        w.dedent();
        w.line("}");
        return;
    }

    // Constrained newtype
    if is_bytes {
        w.line("#[derive(Debug, Clone, PartialEq, Default)]");
        w.line(&format!("pub struct {type_name}(pub {inner_ty});"));
        w.blank();
        w.line(&format!("impl serde::Serialize for {type_name} {{"));
        w.indent();
        w.line("fn serialize<CddlcS: serde::Serializer>(&self, s: CddlcS) -> Result<CddlcS::Ok, CddlcS::Error> {");
        w.indent();
        w.line("base64url_serde::serialize(&self.0, s)");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        w.blank();
        w.line(&format!(
            "impl<'de> serde::Deserialize<'de> for {type_name} {{"
        ));
        w.indent();
        w.line("fn deserialize<CddlcD: serde::Deserializer<'de>>(d: CddlcD) -> Result<Self, CddlcD::Error> {");
        w.indent();
        w.line("base64url_serde::deserialize(d).map(Self)");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    } else {
        w.line(&format!(
            "#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize{})]",
            newtype_ord_json(&a.ty)
        ));
        w.line(&format!("pub struct {type_name}(pub {inner_ty});"));
    }

    // Constraint validation
    if !a.constraints.is_empty() {
        w.blank();
        w.line(&format!("impl {type_name} {{"));
        w.indent();
        w.line(&format!(
            "pub fn new(val: impl Into<{inner_ty}>) -> Result<Self, String> {{"
        ));
        w.indent();
        w.line("let inner = val.into();");
        for c in &a.constraints {
            if let Some(check) = constraint_to_rust_check(c, "inner") {
                w.line(&format!(
                    "if !({check}) {{ return Err(format!(\"constraint violated: {{}}\", {:?})); }}",
                    cddlc_codegen::describe::constraint_description(c)
                ));
            }
        }
        w.line("Ok(Self(inner))");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
    }

    w.blank();
    w.line(&format!("impl {type_name} {{"));
    w.indent();
    w.line("pub fn encode(&self) -> Vec<u8> {");
    w.indent();
    w.line("serde_json::to_vec(self).expect(\"encode\")");
    w.dedent();
    w.line("}");
    w.blank();
    w.line("pub fn decode(data: &[u8]) -> Result<Self, serde_json::Error> {");
    w.indent();
    w.line("serde_json::from_slice(data)");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

// ── JSON roundtrip tests ──────────────────────────────────────────────────────

fn emit_roundtrip_tests_json(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(4);
    let crate_name = format!("{}_json", to_snake_case(&module.name));

    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Roundtrip encode/decode tests: JSON, and CBOR through ciborium");
    w.blank();
    w.line(&format!("use {}::*;", crate_name));
    w.blank();

    for (_, def) in &module.types {
        match def {
            TypeDef::Struct(s) => emit_struct_roundtrip_json(&mut w, s, opts, module),
            TypeDef::Enum(e) => emit_enum_roundtrip_json(&mut w, e, module),
            TypeDef::Alias(a) => emit_alias_roundtrip_json(&mut w, a, opts),
            TypeDef::Array(a) => emit_array_roundtrip_json(&mut w, a),
            TypeDef::Map(m) => emit_map_roundtrip_json(&mut w, m, opts, module),
        }
        w.blank();
    }

    w.finish()
}

/// The CBOR half of a round trip: `original` through ciborium and back.
/// Not for a type `name` that reaches a record matched against its items
/// holding a byte string: that record reads its items as JSON values first,
/// which CBOR's byte strings aren't (RFC 8990's `response-message`,
/// dgtlrift/cddlc#438).
fn emit_cbor_roundtrip(
    w: &mut IndentWriter,
    type_name: &str,
    name: &str,
    module: Option<&IrModule>,
) {
    if module.is_some_and(|m| reaches_matched_bytes(name, m)) {
        w.line("// Not through CBOR: a record here reads its items as JSON values.");
        return;
    }
    w.line("let mut cbor = Vec::new();");
    w.line("ciborium::into_writer(&original, &mut cbor).expect(\"encode cbor\");");
    w.line(&format!("let decoded: {type_name} = ciborium::from_reader(cbor.as_slice()).expect(\"decode cbor\");"));
    w.line("assert_eq!(original, decoded);");
}

/// Whether the type `name` reaches a record matched against its items
/// (`record_backtracks`) that reaches a byte string.
fn reaches_matched_bytes(name: &str, module: &IrModule) -> bool {
    fn refs<'a>(t: &'a TypeRef, out: &mut Vec<&'a str>, bytes: &mut bool) {
        match t {
            TypeRef::Named(n) => out.push(n.as_str()),
            TypeRef::Tagged(_, inner) => refs(inner, out, bytes),
            TypeRef::Choice(cs) => cs.iter().for_each(|c| refs(c, out, bytes)),
            TypeRef::Primitive(Primitive::Bstr) => *bytes = true,
            TypeRef::Primitive(_) => {}
        }
    }
    // The types `n` uses, and whether it holds a byte string itself.
    let uses = |n: &str| -> (Vec<&str>, bool) {
        let (mut out, mut bytes) = (Vec::new(), false);
        match module.get(n) {
            Some(TypeDef::Struct(s)) => {
                s.fields
                    .iter()
                    .for_each(|f| refs(&f.ty, &mut out, &mut bytes));
                for r in s.rest.iter().chain(&s.more_rests) {
                    refs(&r.val_ty, &mut out, &mut bytes);
                }
            }
            Some(TypeDef::Enum(e)) => e
                .variants
                .iter()
                .for_each(|v| refs(&v.ty, &mut out, &mut bytes)),
            Some(TypeDef::Array(a)) => refs(&a.element, &mut out, &mut bytes),
            Some(TypeDef::Map(m)) => refs(&m.val_ty, &mut out, &mut bytes),
            Some(TypeDef::Alias(a)) => refs(&a.ty, &mut out, &mut bytes),
            None => {}
        }
        (out, bytes)
    };
    let reaches_bytes = |start: &str| {
        let mut seen = HashSet::new();
        let mut todo = vec![start];
        while let Some(n) = todo.pop() {
            if !seen.insert(n) {
                continue;
            }
            let (next, bytes) = uses(n);
            if bytes {
                return true;
            }
            todo.extend(next);
        }
        false
    };
    let mut seen = HashSet::new();
    let mut todo = vec![name];
    while let Some(n) = todo.pop() {
        if !seen.insert(n) {
            continue;
        }
        if let Some(TypeDef::Struct(s)) = module.get(n) {
            if s.encoding == cddlc_ir::StructEncoding::Array
                && cddlc_codegen::record_backtracks(s)
                && reaches_bytes(n)
            {
                return true;
            }
        }
        todo.extend(uses(n).0);
    }
    false
}

fn emit_struct_roundtrip_json(
    w: &mut IndentWriter,
    s: &StructDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    let type_name = to_pascal_case(&s.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&s.name));

    if cddlc_codegen::default_is_encodable(s) {
        w.line("#[test]");
        w.line(&format!("fn {test_name}_default() {{"));
        w.indent();
        w.line(&format!("let original = {type_name}::default();"));
        w.line("let buf = original.encode();");
        w.line(&format!(
            "let decoded = {type_name}::decode(&buf).expect(\"decode\");"
        ));
        w.line("assert_eq!(original, decoded);");
        emit_cbor_roundtrip(w, &type_name, &s.name, Some(module));
        w.dedent();
        w.line("}");
    }
    w.blank();

    w.line("#[test]");
    w.line(&format!("fn {test_name}_explicit() {{"));
    w.indent();
    w.line(&format!("let original = {type_name} {{"));
    w.indent();
    for f in &s.fields {
        let fname = field_ident(&f.name);
        let val = if field_literal(f).is_some() {
            "Default::default()".to_owned()
        } else if f.occurrence.is_required() && is_boxed(&s.name, &f.ty, module) {
            format!(
                "Box::new({})",
                default_value_expr(plain_alias(&f.ty, Some(module)), &f.occurrence, opts)
            )
        } else {
            default_value_expr(plain_alias(&f.ty, Some(module)), &f.occurrence, opts)
        };
        w.line(&format!("{fname}: {val},"));
    }
    // An entry for the first computed member, and for each other that needs
    // one, with a key that member takes back (dgtlrift/cddlc#136).
    for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        let val = if i == 0 || cddlc_ir::member_bounds(&r.occurrence).0 > 0 {
            format!(
                "std::collections::BTreeMap::from([({:?}.to_string(), {})])",
                cddlc_codegen::rest_text_key(s, i, 0),
                primitive_default_expr(&r.val_ty, opts)
            )
        } else {
            "Default::default()".to_owned()
        };
        w.line(&format!("{}: {val},", field_ident(&r.name)));
    }
    if !s.more_rests.is_empty() && s.encoding != cddlc_ir::StructEncoding::Array {
        w.line(&format!(
            "{}: Default::default(),",
            wire_order_names(s, module).field
        ));
    }
    w.dedent();
    w.line("};");
    w.line("let buf = original.encode();");
    w.line(&format!(
        "let decoded = {type_name}::decode(&buf).expect(\"decode\");"
    ));
    w.line("assert_eq!(original, decoded);");
    emit_cbor_roundtrip(w, &type_name, &s.name, Some(module));
    w.dedent();
    w.line("}");
}

fn emit_enum_roundtrip_json(w: &mut IndentWriter, e: &EnumDef, module: &IrModule) {
    let type_name = to_pascal_case(&e.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&e.name));
    let mut used_tests = HashSet::from([format!("{test_name}_default")]);

    w.line("#[test]");
    w.line(&format!("fn {test_name}_default() {{"));
    w.indent();
    w.line(&format!("let original = {type_name}::default();"));
    w.line("let buf = original.encode();");
    w.line(&format!(
        "let decoded = {type_name}::decode(&buf).expect(\"decode\");"
    ));
    w.line("assert_eq!(original, decoded);");
    emit_cbor_roundtrip(w, &type_name, &e.name, Some(module));
    w.dedent();
    w.line("}");

    let all_unit = e
        .variants
        .iter()
        .all(|v| matches!(&v.ty, TypeRef::Primitive(Primitive::Null)) || text_literal(v).is_some());
    for v in &e.variants {
        let vname = to_pascal_case(&v.name);
        let construct = match &v.ty {
            _ if text_literal(v).is_some() && all_unit => format!("{type_name}::{vname}"),
            _ if text_literal(v).is_some() || int_literal(v).is_some() => {
                format!(
                    "{type_name}::{vname}({})",
                    marker_name(&e.name, &v.name, module)
                )
            }
            TypeRef::Primitive(Primitive::Tstr) => {
                format!("{}::{}({:?}.to_string())", type_name, vname, "hello")
            }
            TypeRef::Primitive(Primitive::Uint) => format!("{}::{}(0u64)", type_name, vname),
            TypeRef::Primitive(Primitive::Int) => {
                format!("{}::{}({})", type_name, vname, int_variant_value(v))
            }
            TypeRef::Primitive(Primitive::Bool) => format!("{}::{}(false)", type_name, vname),
            TypeRef::Primitive(Primitive::Null) => format!("{}::{}", type_name, vname),
            // A variant of a map type (dgtlrift/cddlc#102).
            TypeRef::Named(n) if is_map_struct(n, module) => {
                if is_boxed(&e.name, &v.ty, module) {
                    format!(
                        "{}::{}(Box::new({}::default()))",
                        type_name,
                        vname,
                        to_pascal_case(n)
                    )
                } else {
                    format!("{}::{}({}::default())", type_name, vname, to_pascal_case(n))
                }
            }
            _ => continue,
        };

        let var_test = variant_test_name(&test_name, &v.name, &mut used_tests);

        w.blank();
        w.line("#[test]");
        w.line(&format!("fn {var_test}() {{"));
        w.indent();
        w.line(&format!("let original = {construct};"));
        w.line("let buf = original.encode();");
        w.line(&format!(
            "let decoded = {type_name}::decode(&buf).expect(\"decode\");"
        ));
        // A map variant with the same members as an earlier one can't be told
        // apart from it on the wire (WebDriver BiDi's `PrintResult` and
        // `CaptureScreenshotResult`, both `{ data: text }`): it decodes as the
        // earlier one, to the same encoding (dgtlrift/cddlc#157).
        let ambiguous = cddlc_codegen::decodes_as_earlier(e, v, module);
        if ambiguous {
            w.line("assert_eq!(decoded.encode(), buf);");
        } else {
            w.line("assert_eq!(original, decoded);");
        }
        w.dedent();
        w.line("}");
    }
}

fn emit_alias_roundtrip_json(w: &mut IndentWriter, a: &AliasDef, opts: &CodegenOptions) {
    if a.constraints.is_empty() && a.tagged.is_none() {
        return;
    }

    let type_name = to_pascal_case(&a.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&a.name));

    w.line("#[test]");
    w.line(&format!("fn {test_name}_default() {{"));
    w.indent();
    w.line(&format!("let original = {type_name}::default();"));
    w.line("let buf = original.encode();");
    w.line(&format!(
        "let decoded = {type_name}::decode(&buf).expect(\"decode\");"
    ));
    w.line("assert_eq!(original, decoded);");
    emit_cbor_roundtrip(w, &type_name, &a.name, None);
    w.dedent();
    w.line("}");

    let _ = opts;
}

/// A table in JSON: an object, through serde (dgtlrift/cddlc#82).
fn emit_map_json(w: &mut IndentWriter, m: &MapDef, opts: &CodegenOptions) {
    emit_doc(w, m.doc.as_deref());
    if m.deprecated {
        w.line("#[deprecated]");
    }
    let type_name = to_pascal_case(&m.name);
    let key = typeref_to_rust(&m.key_ty, opts);
    let val = typeref_to_rust(&m.val_ty, opts);
    w.line(&format!(
        "pub type {type_name} = std::collections::BTreeMap<{key}, {val}>;"
    ));
    w.blank();
    w.line(&format!(
        "pub fn encode_{type_name}(val: &{type_name}) -> Vec<u8> {{"
    ));
    w.line("    serde_json::to_vec(val).expect(\"encode\")");
    w.line("}");
    w.blank();
    w.line(&format!(
        "pub fn decode_{type_name}(data: &[u8]) -> Result<{type_name}, serde_json::Error> {{"
    ));
    w.line("    serde_json::from_slice(data)");
    w.line("}");
}

fn emit_map_roundtrip_json(
    w: &mut IndentWriter,
    m: &MapDef,
    opts: &CodegenOptions,
    module: &IrModule,
) {
    let type_name = to_pascal_case(&m.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&m.name));
    w.line("#[test]");
    w.line(&format!("fn {test_name}() {{"));
    w.indent();
    w.line(&format!("let mut original = {type_name}::new();"));
    // A JSON object's keys are text: a key enum that can hold text (`int /
    // text`) gets a text key, which reads back as the same variant.
    let text_key = match &m.key_ty {
        TypeRef::Named(n) => match module.get(n) {
            Some(TypeDef::Enum(e)) => e
                .variants
                .iter()
                .find(|v| {
                    matches!(&v.ty, TypeRef::Primitive(Primitive::Tstr))
                        && literal_eq(&v.constraints).is_none()
                })
                .map(|v| {
                    format!(
                        "{}::{}(\"k\".to_string())",
                        to_pascal_case(n),
                        to_pascal_case(&v.name)
                    )
                }),
            _ => None,
        },
        _ => None,
    };
    w.line(&format!(
        "original.insert({}, {});",
        text_key.unwrap_or_else(|| primitive_default_expr(&m.key_ty, opts)),
        primitive_default_expr(&m.val_ty, opts)
    ));
    w.line(&format!("let buf = encode_{type_name}(&original);"));
    w.line(&format!(
        "let decoded = decode_{type_name}(&buf).expect(\"decode\");"
    ));
    w.line("assert_eq!(original, decoded);");
    w.dedent();
    w.line("}");
}

fn emit_array_roundtrip_json(w: &mut IndentWriter, a: &ArrayDef) {
    let type_name = to_pascal_case(&a.name);
    let test_name = format!("roundtrip_{}", to_snake_case(&a.name));
    let fn_enc = format!("encode_{type_name}");
    let fn_dec = format!("decode_{type_name}");

    w.line("#[test]");
    w.line(&format!("fn {test_name}_empty() {{"));
    w.indent();
    w.line(&format!("let original: {type_name} = Vec::new();"));
    w.line(&format!("let buf = {fn_enc}(&original);"));
    w.line(&format!("let decoded = {fn_dec}(&buf).expect(\"decode\");"));
    w.line("assert_eq!(original, decoded);");
    w.dedent();
    w.line("}");
}

/// `opts` with `--max-str` raised to what `constraints` need with `--no-std`:
/// a pinned literal's length, a `.size`'s bound (dgtlrift/cddlc#137). A
/// literal longer than `--max-str` didn't fit its `heapless` string.
fn sized_for(constraints: &[Constraint], opts: &CodegenOptions) -> CodegenOptions {
    let need = constraints
        .iter()
        .filter_map(|c| match c {
            Constraint::Eq(cddlc_ir::LiteralValue::Text(t)) => Some(t.len()),
            Constraint::Eq(cddlc_ir::LiteralValue::Bytes(b)) => Some(b.len()),
            Constraint::SizeExact(n) | Constraint::SizeRange { max: Some(n), .. } => Some(*n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let mut out = opts.clone();
    if opts.no_std && need > out.max_str {
        out.max_str = need;
    }
    out
}

/// Whether a type has a `float16` or a `float` (any width), which minicbor reads with its
/// `half` feature (dgtlrift/cddlc#137).
fn module_has_float16(module: &IrModule) -> bool {
    fn has(t: &TypeRef) -> bool {
        match t {
            // `float` is any width: minicbor reads a float16 with `half`
            // (dgtlrift/cddlc#504).
            TypeRef::Primitive(Primitive::Float16 | Primitive::Float) => true,
            TypeRef::Tagged(_, i) => has(i),
            TypeRef::Choice(cs) => cs.iter().any(has),
            _ => false,
        }
    }
    module.types.values().any(|d| match d {
        TypeDef::Struct(s) => s.fields.iter().any(|f| has(&f.ty)),
        TypeDef::Enum(e) => e.variants.iter().any(|v| has(&v.ty)),
        TypeDef::Array(a) => has(&a.element),
        TypeDef::Map(m) => has(&m.key_ty) || has(&m.val_ty),
        TypeDef::Alias(a) => has(&a.ty),
    })
}
