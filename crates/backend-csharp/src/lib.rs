/// C# / .NET Core backend for cddlc.
///
/// Emits a .NET 8 library and its tests:
///   <module>-cbor/
///     <module>-cbor.sln                  ← both projects: `dotnet test`, `dotnet pack`
///     src/<module>-cbor.csproj           ← the library: net8.0, System.Formats.Cbor, packable
///     src/<Module>.cs                    ← types + Encode/Decode
///     tests/<module>-cbor.Tests.csproj   ← xUnit, referencing the library
///     tests/RoundtripTests.cs            ← xUnit roundtrip tests
use cddlc_codegen::{
    to_pascal_case, to_snake_case, Backend, CodegenError, CodegenOptions, CodegenOutput,
    GeneratedFile, IndentWriter,
};
use cddlc_ir::{
    AliasDef, ArrayDef, Constraint, EnumDef, EnumVariant, IrModule, LiteralValue, MapDef,
    Occurrence, Primitive, StructDef, TypeDef, TypeRef,
};

pub struct CSharpBackend;

impl Backend for CSharpBackend {
    fn language_name(&self) -> &str {
        "C#"
    }
    fn file_extension(&self) -> &str {
        "cs"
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
        cddlc_codegen::check_rest_keys(module, opts, "C#", true)?;
        cddlc_codegen::check_several_rests(module, "C#", opts)?;
        // A rule whose class would clash with a member of its JSON converter
        // (`write` → `Write`) is `<module>-<rule>` (dgtlrift/cddlc#191).
        let renamed =
            cddlc_codegen::rename_types(module, &cddlc_codegen::csharp_reserved_renames(module));
        let module = &renamed;
        // The named types whose value may be JSON null.
        NULLABLE_TYPES.with(|n| {
            *n.borrow_mut() = module
                .types
                .keys()
                .filter(|k| accepts_null(k, module))
                .map(|k| k.to_string())
                .collect()
        });
        // The variants that hold their enum again (dgtlrift/cddlc#224).
        RECURSIVE_VARIANTS.with(|r| {
            *r.borrow_mut() = module
                .types
                .iter()
                .filter_map(|(n, d)| match d {
                    TypeDef::Enum(e) => Some((n, e)),
                    _ => None,
                })
                .flat_map(|(n, e)| {
                    e.variants
                        .iter()
                        .filter(|v| cddlc_codegen::is_indirect(n, &v.ty, module))
                        .map(move |v| (n.to_string(), v.name.to_string()))
                })
                .collect()
        });
        let name = module.name.as_str();
        let fmt_tag = if opts.is_json() { "json" } else { "cbor" };
        let crate_dir = format!("{name}-{fmt_tag}");
        let ns = to_pascal_case(name);
        CS_NS.with(|n| *n.borrow_mut() = ns.clone());

        Ok(CodegenOutput {
            files: vec![
                GeneratedFile {
                    path: format!("{crate_dir}/src/{crate_dir}.csproj"),
                    content: emit_csproj(name, opts),
                },
                GeneratedFile {
                    path: format!("{crate_dir}/src/{ns}.cs"),
                    content: emit_source(module, opts),
                },
                GeneratedFile {
                    path: format!("{crate_dir}/tests/RoundtripTests.cs"),
                    content: emit_tests(module, opts),
                },
                GeneratedFile {
                    path: format!("{crate_dir}/tests/{crate_dir}.Tests.csproj"),
                    content: emit_tests_csproj(&crate_dir, opts),
                },
                GeneratedFile {
                    path: format!("{crate_dir}/{crate_dir}.sln"),
                    content: emit_sln(&crate_dir),
                },
            ],
        })
    }
}

// ── .csproj ───────────────────────────────────────────────────────────────────

fn emit_csproj(name: &str, opts: &CodegenOptions) -> String {
    let fmt_tag = if opts.is_json() { "json" } else { "cbor" };
    let ns = to_pascal_case(name);
    let cbor_ref = if opts.is_json() {
        "".into()
    } else {
        "  <ItemGroup>\n    <!-- CBOR runtime ships in-box with .NET 5+ -->\n    <PackageReference Include=\"System.Formats.Cbor\" Version=\"8.*\" />\n  </ItemGroup>\n\n".to_owned()
    };
    let header = cddlc_codegen::header_text(opts, cddlc_codegen::CommentStyle::Xml);
    // The library alone, so `dotnet pack` makes a package of it; its tests
    // are a project of their own.
    format!(
        r#"{header}<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net8.0</TargetFramework>
    <Nullable>enable</Nullable>
    <ImplicitUsings>enable</ImplicitUsings>
    <AllowUnsafeBlocks>false</AllowUnsafeBlocks>
    <RootNamespace>{ns}</RootNamespace>
    <AssemblyName>{name}-{fmt_tag}</AssemblyName>
    <IsPackable>true</IsPackable>
    <PackageId>{name}-{fmt_tag}</PackageId>
    <Version>0.1.0</Version>
    <Description>{ns} types with {} encoding, generated by cddlc from {name}.cddl.</Description>
  </PropertyGroup>

  <ItemGroup>
    <InternalsVisibleTo Include="{name}-{fmt_tag}.Tests" />
  </ItemGroup>

{cbor_ref}</Project>
"#,
        if opts.is_json() { "JSON" } else { "CBOR" }
    )
}

/// The tests' project: xUnit, referencing the library.
fn emit_tests_csproj(crate_dir: &str, opts: &CodegenOptions) -> String {
    let header = cddlc_codegen::header_text(opts, cddlc_codegen::CommentStyle::Xml);
    format!(
        r#"{header}<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net8.0</TargetFramework>
    <Nullable>enable</Nullable>
    <ImplicitUsings>enable</ImplicitUsings>
    <IsPackable>false</IsPackable>
    <IsTestProject>true</IsTestProject>
    <!-- Runs on a newer .NET when 8.0 isn't installed (an SDK 9 or 10 alone). -->
    <RollForward>Major</RollForward>
  </PropertyGroup>

  <ItemGroup>
    <ProjectReference Include="../src/{crate_dir}.csproj" />
  </ItemGroup>

  <ItemGroup>
    <PackageReference Include="Microsoft.NET.Test.Sdk" Version="17.*" />
    <PackageReference Include="xunit"                  Version="2.*" />
    <PackageReference Include="xunit.runner.visualstudio" Version="2.*" />
  </ItemGroup>
</Project>
"#
    )
}

/// A GUID for a solution's project, made from its name, so the output is
/// the same each time.
fn project_guid(name: &str) -> String {
    // FNV-1a, twice over, for 128 bits.
    let mut a: u64 = 0xcbf29ce484222325;
    let mut b: u64 = 0x84222325cbf29ce4;
    for byte in name.bytes() {
        a = (a ^ byte as u64).wrapping_mul(0x100000001b3);
        b = (b ^ byte as u64).wrapping_mul(0x100000001b3).rotate_left(7);
    }
    let h = format!("{a:016X}{b:016X}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// The solution of the library and its tests, so `dotnet test` and
/// `dotnet pack` work from the package's directory.
fn emit_sln(crate_dir: &str) -> String {
    const CSPROJ: &str = "FAE04EC0-301F-11D3-BF4B-00C04F79EFBC";
    let lib = project_guid(crate_dir);
    let tests = project_guid(&format!("{crate_dir}.Tests"));
    let mut out = String::from(
        "\nMicrosoft Visual Studio Solution File, Format Version 12.00\n# Visual Studio Version 17\n\
         VisualStudioVersion = 17.0.31903.59\nMinimumVisualStudioVersion = 10.0.40219.1\n",
    );
    out.push_str(&format!(
        "Project(\"{{{CSPROJ}}}\") = \"{crate_dir}\", \"src\\{crate_dir}.csproj\", \"{{{lib}}}\"\nEndProject\n"
    ));
    out.push_str(&format!(
        "Project(\"{{{CSPROJ}}}\") = \"{crate_dir}.Tests\", \"tests\\{crate_dir}.Tests.csproj\", \"{{{tests}}}\"\nEndProject\n"
    ));
    out.push_str("Global\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\n\t\tDebug|Any CPU = Debug|Any CPU\n\t\tRelease|Any CPU = Release|Any CPU\n\tEndGlobalSection\n\tGlobalSection(ProjectConfigurationPlatforms) = postSolution\n");
    for g in [&lib, &tests] {
        for cfg in ["Debug", "Release"] {
            out.push_str(&format!(
                "\t\t{{{g}}}.{cfg}|Any CPU.ActiveCfg = {cfg}|Any CPU\n"
            ));
            out.push_str(&format!(
                "\t\t{{{g}}}.{cfg}|Any CPU.Build.0 = {cfg}|Any CPU\n"
            ));
        }
    }
    out.push_str("\tEndGlobalSection\nEndGlobal\n");
    out
}

// ── Source file ───────────────────────────────────────────────────────────────

fn emit_source(module: &IrModule, opts: &CodegenOptions) -> String {
    let name = module.name.as_str();
    let ns = to_pascal_case(name);
    let mut w = IndentWriter::new(4);

    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    let fmt_label = if opts.is_json() {
        "JSON (RFC 8259)"
    } else {
        "CBOR (RFC 8949)"
    };
    w.line(&format!("// Format: {fmt_label}"));
    if opts.dcbor {
        w.line("// Encoding: deterministic (dCBOR)");
    }
    w.blank();
    w.line("using System;");
    w.line("using System.Collections.Generic;");
    if opts.is_json() {
        w.line("using System.Text.Json;");
        w.line("using System.Text.Json.Serialization;");
    } else {
        w.line("using System.Formats.Cbor;");
    }
    w.blank();
    w.line(&format!("namespace {ns};"));
    w.blank();

    // Emit error / helper type
    w.line("/// <summary>Field-level validation exception.</summary>");
    let exc_name = if opts.is_json() {
        "JsonValidationException"
    } else {
        "CborValidationException"
    };
    w.line(&format!("public sealed class {exc_name} : Exception"));
    w.line("{");
    w.indent();
    w.line("public string FieldName { get; }");
    w.line("/// <summary>What the value broke: <c>value must be &lt;= 5</c>.</summary>");
    w.line("public string Description { get; }");
    w.line(&format!(
        "public {exc_name}(string fieldName, string message)"
    ));
    w.indent();
    w.line(": base($\"Validation failed for '{fieldName}': {message}\")");
    w.dedent();
    w.line("{ FieldName = fieldName; Description = message; }");
    w.dedent();
    w.line("}");
    w.blank();

    // JSON: emit base64url helpers
    if opts.is_json() {
        w.line("internal static class Base64Url");
        w.line("{");
        w.indent();
        w.line("public static string Encode(byte[] data)");
        w.indent();
        w.line("=> Convert.ToBase64String(data).Replace('+', '-').Replace('/', '_').TrimEnd('=');");
        w.dedent();
        w.blank();
        w.line("public static byte[] Decode(string? s)");
        w.line("{");
        w.indent();
        // Not a string (a JSON null): a JSON error, so a choice tries its
        // next alternative.
        w.line("if (s is null) throw new JsonException(\"expected base64url text\");");
        w.line("s = s.Replace('-', '+').Replace('_', '/');");
        w.line("switch (s.Length % 4) { case 2: s += \"==\"; break; case 3: s += \"=\"; break; }");
        w.line("return Convert.FromBase64String(s);");
        w.dedent();
        w.line("}");
        w.dedent();
        w.line("}");
        w.blank();
    }

    if opts.is_json() {
        emit_json_helpers(&mut w);
    } else {
        let matched = module_matches_records(module);
        for l in CS_DECODE_ERROR.lines() {
            if l.is_empty() {
                w.blank();
            } else {
                w.line(l);
            }
        }
        w.blank();
        emit_cbor_helpers(&mut w, matched);
    }
    if module_matches_records(module) {
        for l in CS_MATCH.lines() {
            if l.is_empty() {
                w.blank();
            } else {
                w.line(l);
            }
        }
        w.blank();
    }

    // Emit each type
    for (_, def) in &module.types {
        emit_type(&mut w, def, module, &ns, opts);
        w.blank();
    }

    w.finish()
}

fn emit_type(
    w: &mut IndentWriter,
    def: &TypeDef,
    module: &IrModule,
    ns: &str,
    opts: &CodegenOptions,
) {
    match def {
        TypeDef::Struct(s) => emit_struct(w, module, s, opts),
        TypeDef::Enum(e) => emit_enum(w, e, ns, opts),
        TypeDef::Array(a) => match flat_record(a, module) {
            Some(rec) => emit_flat_array(w, a, rec, opts),
            None => emit_array(w, a, opts),
        },
        TypeDef::Alias(a) => emit_alias(w, a, opts),
        TypeDef::Map(m) => emit_map(w, m, opts),
    }
}

// ── Class (struct) ────────────────────────────────────────────────────────────

fn emit_struct(w: &mut IndentWriter, module: &IrModule, s: &StructDef, opts: &CodegenOptions) {
    emit_doc_comment(w, s.doc.as_deref());
    if s.deprecated {
        w.line("[Obsolete]");
    }

    let type_name = to_pascal_case(&s.name);

    let record = s.encoding == cddlc_ir::StructEncoding::Array;
    if record && opts.is_json() {
        w.line(&format!(
            "[JsonConverter(typeof({type_name}JsonConverter))]"
        ));
    }
    // A map has only the members its schema gives it (dgtlrift/cddlc#102).
    if !record && opts.is_json() && s.rest.is_none() {
        w.line("[JsonUnmappedMemberHandling(JsonUnmappedMemberHandling.Disallow)]");
    }
    // JSON's other entries convert around the serializer (dgtlrift/cddlc#82).
    if opts.is_json() && s.rest.is_some() {
        w.line(&format!(
            "public sealed class {type_name} : IJsonOnSerializing, IJsonOnDeserialized"
        ));
    } else {
        w.line(&format!("public sealed class {type_name}"));
    }
    w.line("{");
    w.indent();

    // Properties
    for f in &s.fields {
        emit_doc_comment(w, f.doc.as_deref());
        if f.deprecated {
            w.line("[Obsolete]");
        }
        if opts.is_json() && !record {
            // JsonPropertyName attribute
            w.line(&format!(
                "[JsonPropertyName({})]",
                q_lit(&cddlc_codegen::field_key_json(&f.key))
            ));
            // Skip null for optional fields
            if matches!(f.occurrence, Occurrence::Optional) {
                w.line("[JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]");
            }
            // A required member must be there: the serializer would leave it
            // at its default.
            if matches!(f.occurrence, Occurrence::Required) {
                w.line("[JsonRequired]");
            }
            if cs_optional_nil(&f.ty, &f.occurrence) {
                w.line("[JsonConverter(typeof(PresentNullJsonConverter))]");
            } else if matches!(f.occurrence, Occurrence::Optional | Occurrence::Required) {
                if matches!(cs_base(&f.ty), TypeRef::Primitive(Primitive::Bstr)) {
                    w.line("[JsonConverter(typeof(Base64UrlJsonConverter))]");
                } else if cs_typeref(&f.ty, opts) == "object" {
                    w.line(&format!(
                        "[JsonConverter(typeof({type_name}{}Json))]",
                        to_pascal_case(&f.name)
                    ));
                }
            }
        }
        let ty = cs_field_type(&f.ty, &f.occurrence, opts);
        let pname = to_pascal_case(&f.name);
        // A required member that's a reference type starts at its type's
        // default, so `new T()` encodes.
        let init = if matches!(f.occurrence, Occurrence::Optional) {
            String::new()
        } else if matches!(f.occurrence, Occurrence::Required) && !f.constraints.is_empty() {
            format!(
                " = {};",
                cs_valid_constrained_value(&f.constraints, &f.ty, opts)
            )
        } else if cs_is_value_type(&f.ty, opts) && matches!(f.occurrence, Occurrence::Required) {
            String::new()
        } else {
            format!(
                " = {};",
                cs_default_value(&f.ty, &f.occurrence, opts).trim()
            )
        };
        w.line(&format!("public {ty} {pname} {{ get; set; }}{init}"));
    }
    // The map's other entries (dgtlrift/cddlc#82), typed as in CBOR. In JSON
    // the serializer's extension data carries them as JSON elements, which a
    // non-public property converts to and from the values' type. Several
    // members with computed keys each hold their own (dgtlrift/cddlc#136).
    if opts.is_json() && !s.more_rests.is_empty() {
        emit_routed_rests_json(w, s, &type_name, opts);
    }
    for r in s
        .rest
        .iter()
        .chain(&s.more_rests)
        .filter(|_| !(opts.is_json() && !s.more_rests.is_empty()))
    {
        w.line("/// <summary>The map's other entries.</summary>");
        let pname = to_pascal_case(&r.name);
        if opts.is_json() {
            let vt = cs_typeref(&r.val_ty, opts);
            w.line("[JsonIgnore]");
            w.line(&format!(
                "public Dictionary<string, {vt}> {pname} {{ get; set; }} = new();"
            ));
            w.line("[JsonExtensionData]");
            w.line("[JsonInclude]");
            w.line(&format!(
                "internal Dictionary<string, JsonElement>? {pname}Json {{ get; set; }}"
            ));
            w.line("void IJsonOnSerializing.OnSerializing()");
            w.line("{");
            w.indent();
            // A named member's key isn't one of the other entries: it would be
            // written twice.
            let named: Vec<String> = s
                .fields
                .iter()
                .map(|f| format!("{}", q_lit(&cddlc_codegen::field_key_json(&f.key))))
                .collect();
            if !named.is_empty() {
                w.line(&format!("foreach (var k in {pname}.Keys)"));
                w.line(&format!(
                    "    if (k is {}) throw new JsonException($\"{type_name}: other entry '{{k}}' is a named member's key\");",
                    named.join(" or ")
                ));
            }
            w.line(&format!(
                "{pname}Json = {pname}.ToDictionary(kv => kv.Key, kv => JsonDocument.Parse({}).RootElement.Clone());",
                cs_json_to_bytes(&r.val_ty, "kv.Value", opts)
            ));
            w.dedent();
            w.line("}");
            w.line("void IJsonOnDeserialized.OnDeserialized()");
            w.line("{");
            w.indent();
            w.line(&format!(
                "{pname} = ({pname}Json ?? new()).ToDictionary(kv => kv.Key, kv => {});",
                cs_json_from_element(&r.val_ty, "kv.Value", opts)
            ));
            w.line(&format!("{pname}Json = null;"));
            w.dedent();
            w.line("}");
        } else {
            let key = rest_key_cs(r, opts);
            w.line(&format!(
                "public Dictionary<{key}, {}> {pname} {{ get; set; }} = {};",
                cs_typeref(&r.val_ty, opts),
                cs_new_dictionary(&key)
            ));
        }
    }
    w.blank();
    if !s.more_rests.is_empty() && !opts.is_json() {
        emit_wire_order(w, s, &wire_order_names(module, s));
    }
    emit_cs_struct_default(w, s, &type_name, &to_pascal_case(&module.name), opts);
    w.blank();

    if record && !opts.is_json() {
        emit_record_cbor(w, s, &type_name, opts);
        w.dedent();
        w.line("}");
        return;
    }

    // Encode method
    emit_struct_encode(w, s, opts);
    w.blank();

    // Decode static method
    emit_struct_decode(w, module, s, opts);

    w.dedent();
    w.line("}");
    if record {
        w.blank();
        emit_record_json_converter(w, s, &type_name, opts);
    } else if opts.is_json() {
        for f in &s.fields {
            if matches!(f.occurrence, Occurrence::Optional | Occurrence::Required)
                && cs_typeref(&f.ty, opts) == "object"
            {
                w.blank();
                emit_choice_member_converter(
                    w,
                    &format!("{type_name}{}Json", to_pascal_case(&f.name)),
                    &f.ty,
                    opts,
                );
            }
        }
    }
}

/// A record's Encode / Decode (RFC 8610 §3.4): an array of the members' values,
/// in order. Optional members come last: those present are written up to the
/// first absent one, and one set after an absent one is an error.
/// Whether a map's other entries have plain `tstr` keys (otherwise they hold
/// their key type; dgtlrift/cddlc#136).
fn text_rest(r: &cddlc_ir::MapRest) -> bool {
    matches!(r.key_ty, TypeRef::Primitive(Primitive::Tstr))
}

/// The C# type of a map's other entries' keys.
/// The comparer a dictionary with `key` keys needs, if any: a `byte[]` key
/// compares by its bytes, not by reference, so a key built again finds its
/// entry (dgtlrift/cddlc#287). A choice's keys compare by their encoding
/// (`emit_choice_equality`).
fn cs_dictionary_comparer(key: &str) -> &'static str {
    if key == "byte[]" {
        "Cddl_.Bytes"
    } else {
        ""
    }
}

/// `new(...)` for a dictionary with `key` keys, with its comparer.
fn cs_new_dictionary(key: &str) -> String {
    format!("new({})", cs_dictionary_comparer(key))
}

fn rest_key_cs(r: &cddlc_ir::MapRest, opts: &CodegenOptions) -> String {
    if text_rest(r) {
        "string".into()
    } else {
        cs_typeref(&r.key_ty, opts)
    }
}

/// Writes a map member's key: its text, or an integer key as an integer
/// (dgtlrift/cddlc#176).
fn cs_key_write(key: &cddlc_ir::FieldKey) -> String {
    match key {
        cddlc_ir::FieldKey::Text(t) => format!("writer.WriteTextString({});", q_lit(&t.as_str())),
        cddlc_ir::FieldKey::Uint(n) => format!("writer.WriteUInt64({n}UL);"),
        cddlc_ir::FieldKey::Int(n) if *n >= 0 => format!("writer.WriteUInt64({n}UL);"),
        cddlc_ir::FieldKey::Int(n) => format!("writer.WriteInt64({n}L);"),
    }
}

fn emit_record_cbor(w: &mut IndentWriter, s: &StructDef, type_name: &str, opts: &CodegenOptions) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_cbor_matched(w, s, type_name, opts);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_cbor_repeated(w, s, ri, type_name, opts);
        return;
    }
    let optional: Vec<_> = s
        .fields
        .iter()
        .filter(|f| matches!(f.occurrence, Occurrence::Optional))
        .collect();
    let required = s.fields.len() - optional.len();
    w.line("public void Encode(CborWriter writer)");
    w.line("{");
    w.indent();
    for pair in optional.windows(2) {
        w.line(&format!(
            "if (this.{} is not null && this.{} is null) throw new InvalidOperationException({});",
            to_pascal_case(&pair[1].name),
            to_pascal_case(&pair[0].name),
            q_lit(&format!(
                "{type_name}.{}: set, but an optional member before it isn't",
                pair[1].name
            ))
        ));
    }
    if let Some(tag) = s.tagged {
        w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
    }
    let present: String = optional
        .iter()
        .map(|f| format!(" + (this.{} is not null ? 1 : 0)", to_pascal_case(&f.name)))
        .collect();
    w.line(&format!("writer.WriteStartArray({required}{present});"));
    for f in &s.fields {
        let expr = format!("this.{}", to_pascal_case(&f.name));
        if matches!(f.occurrence, Occurrence::Optional) {
            w.line(&format!("if ({expr} is not null)"));
            w.line("{");
            w.indent();
            emit_cs_encode_typeref(w, &f.ty, &cs_present_expr(&f.ty, &expr, opts), opts);
            w.dedent();
            w.line("}");
        } else {
            emit_cs_encode_value(w, &f.ty, &expr, &f.occurrence, opts);
        }
    }
    w.line("writer.WriteEndArray();");
    w.dedent();
    w.line("}");
    w.blank();

    // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).

    w.line(&format!(

        "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"

    ));

    w.blank();

    w.line(&format!(
        "public static {type_name} Decode(CborReader reader)"
    ));
    w.line("{");
    w.indent();
    if let Some(tag) = s.tagged {
        w.line("var tag = reader.ReadTag();");
        w.line(&format!(
            "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
            tag.0
        ));
    }
    for f in &s.fields {
        let ty = cs_field_type(&f.ty, &f.occurrence, opts);
        let local = cs_local(&f.name);
        let def = cs_default_value(&f.ty, &f.occurrence, opts);
        w.line(&format!("{ty} {local} = {def};"));
    }
    // One optional member before required ones: present when the array holds
    // every member, so count the items first, on a copy of the array's
    // encoding (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);
    if before.is_some() {
        w.line("var encoded = reader.ReadEncodedValue();");
        w.line("var probe = new CborReader(encoded, reader.ConformanceMode);");
        w.line("probe.ReadStartArray();");
        w.line("int count = 0;");
        w.line(
            "while (probe.PeekState() != CborReaderState.EndArray) { probe.SkipValue(); count++; }",
        );
        w.line("reader = new CborReader(encoded, reader.ConformanceMode);");
    }
    w.line("var length = reader.ReadStartArray();");
    w.line("int read = 0;");
    w.line("bool More() => length is int n ? read < n : reader.PeekState() != CborReaderState.EndArray;");
    for (i, f) in s.fields.iter().enumerate() {
        let local = cs_local(&f.name);
        if matches!(f.occurrence, Occurrence::Optional) {
            // Before a required member, the array's length says whether it's
            // there; at the end, whether an item is left.
            match &before {
                Some(b) => w.line(&format!("if (count > {})", required + b[i])),
                None => w.line("if (More())"),
            }
            w.line("{");
            w.indent();
            cs_enter(w, "$\"[{read}]\"", &f.ty);
            emit_cs_decode_field(
                w,
                &f.ty,
                &local,
                &f.constraints,
                &f.name,
                &f.occurrence,
                opts,
            );
            cs_leave(w);
            w.line("read++;");
            w.dedent();
            w.line("}");
        } else {
            w.line(&format!(
                "if (!More()) throw Cddl_.Fail({});",
                q_lit(&format!("item '{}' ({type_name})", f.name))
            ));
            cs_enter(w, "$\"[{read}]\"", &f.ty);
            emit_cs_decode_field(
                w,
                &f.ty,
                &local,
                &f.constraints,
                &f.name,
                &f.occurrence,
                opts,
            );
            cs_leave(w);
            w.line("read++;");
        }
    }
    w.line(&format!(
        "if (More()) throw Cddl_.Fail({});",
        q_lit(&format!("no more items ({type_name})"))
    ));
    w.line("reader.ReadEndArray();");
    w.line(&format!("return new {type_name}"));
    w.line("{");
    w.indent();
    for f in &s.fields {
        w.line(&format!(
            "{} = {},",
            to_pascal_case(&f.name),
            cs_local(&f.name)
        ));
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
}

/// Throws (`exc`) unless a repeated member's item count, `n`, is within its
/// bounds (dgtlrift/cddlc#134).
fn emit_cs_repeat_check(
    w: &mut IndentWriter,
    type_name: &str,
    f: &cddlc_ir::FieldDef,
    n: &str,
    exc: &str,
) {
    let (min, max) = cddlc_codegen::repeat_bounds(&f.occurrence);
    if min > 0 {
        w.line(&format!(
            "if ({n} < {min}) throw new {exc}({});",
            q_lit(&format!(
                "{type_name}.{}: needs at least {min} items",
                f.name
            ))
        ));
    }
    if let Some(max) = max {
        w.line(&format!(
            "if ({n} > {max}) throw new {exc}({});",
            q_lit(&format!(
                "{type_name}.{}: has more than {max} items",
                f.name
            ))
        ));
    }
}

/// A record matched by type, in CBOR (dgtlrift/cddlc#134): every present
/// item, in order. Each member's trial reads an item from a copy of the
/// array's encoding; `CddlMatch_.Match` says which items each member takes,
/// and they're read in order.
fn emit_record_cbor_matched(
    w: &mut IndentWriter,
    s: &StructDef,
    type_name: &str,
    opts: &CodegenOptions,
) {
    w.line("public void Encode(CborWriter writer)");
    w.line("{");
    w.indent();
    let mut len = s
        .fields
        .iter()
        .filter(|f| f.occurrence.is_required())
        .count()
        .to_string();
    for f in &s.fields {
        let p = to_pascal_case(&f.name);
        if f.occurrence.is_repeated() {
            emit_cs_repeat_check(
                w,
                type_name,
                f,
                &format!("this.{p}.Count"),
                "InvalidOperationException",
            );
            len.push_str(&format!(" + this.{p}.Count"));
        } else if !f.occurrence.is_required() {
            len.push_str(&format!(" + (this.{p} is not null ? 1 : 0)"));
        }
    }
    if let Some(tag) = s.tagged {
        w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
    }
    w.line(&format!("writer.WriteStartArray({len});"));
    for f in &s.fields {
        let expr = format!("this.{}", to_pascal_case(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!("foreach (var item in {expr})"));
            w.line("{");
            w.indent();
            emit_cs_encode_typeref(w, &f.ty, "item", opts);
            w.dedent();
            w.line("}");
        } else if matches!(f.occurrence, Occurrence::Optional) {
            w.line(&format!("if ({expr} is not null)"));
            w.line("{");
            w.indent();
            emit_cs_encode_typeref(w, &f.ty, &cs_present_expr(&f.ty, &expr, opts), opts);
            w.dedent();
            w.line("}");
        } else {
            emit_cs_encode_value(w, &f.ty, &expr, &f.occurrence, opts);
        }
    }
    w.line("writer.WriteEndArray();");
    w.dedent();
    w.line("}");
    w.blank();

    // Whether a reader's next item is a value of member m.
    w.line("static bool FitMember(CborReader reader, int m)");
    w.line("{");
    w.indent();
    w.line("switch (m)");
    w.line("{");
    w.indent();
    for (k, f) in s.fields.iter().enumerate() {
        w.line(&format!("case {k}:"));
        w.line("{");
        w.indent();
        // `default!`, not the type's default: in a type's own code, a member
        // named after a type (`Option` in `Message`) hides it.
        let ty = cs_field_type(&f.ty, &Occurrence::Required, opts);
        w.line(&format!("{ty} v = default!;"));
        emit_cs_decode_field(
            w,
            &f.ty,
            "v",
            &f.constraints,
            &f.name,
            &Occurrence::Required,
            opts,
        );
        w.line("return true;");
        w.dedent();
        w.line("}");
    }
    w.line("default: return false;");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();

    w.line(&format!(
        "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"
    ));
    w.blank();
    w.line(&format!(
        "public static {type_name} Decode(CborReader reader)"
    ));
    w.line("{");
    w.indent();
    if let Some(tag) = s.tagged {
        w.line("var tag = reader.ReadTag();");
        w.line(&format!(
            "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
            tag.0
        ));
    }
    for f in &s.fields {
        let ty = cs_field_type(&f.ty, &f.occurrence, opts);
        let local = cs_local(&f.name);
        let def = cs_default_value(&f.ty, &f.occurrence, opts);
        w.line(&format!("{ty} {local} = {def};"));
    }
    w.line("var encoded = reader.ReadEncodedValue();");
    w.line("var mode = reader.ConformanceMode;");
    w.line("var probe = new CborReader(encoded, mode);");
    w.line("probe.ReadStartArray();");
    w.line("int count = 0;");
    w.line("while (probe.PeekState() != CborReaderState.EndArray) { probe.SkipValue(); count++; }");
    w.line("var counts = CddlMatch_.Match(");
    w.line(&format!("    {},", cs_match_bounds(s)));
    w.line("    count,");
    w.line("    (m, i) => Cddl_.Fits(() =>");
    w.line("    {");
    w.line("        var r = new CborReader(encoded, mode);");
    w.line("        r.ReadStartArray();");
    w.line("        for (int k = 0; k < i; k++) r.SkipValue();");
    w.line("        return FitMember(r, m);");
    w.line("    }),");
    w.line("    out int stuck);");
    w.line("reader = new CborReader(encoded, mode);");
    let need: u64 = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|b| b.0)
        .sum();
    w.line("if (counts is null)");
    w.line("{");
    w.indent();
    w.line(&format!(
        "if (stuck >= count) throw Cddl_.Fail({});",
        q_lit(&format!("at least {need} items ({type_name})"))
    ));
    w.line(&format!(
        "throw Cddl_.Fail({}, $\"[{{stuck}}]\");",
        q_lit(&format!("an item a member of {} takes", s.name))
    ));
    w.dedent();
    w.line("}");
    w.line("reader.ReadStartArray();");
    w.line("int read = 0;");
    for (k, f) in s.fields.iter().enumerate() {
        let local = cs_local(&f.name);
        if f.occurrence.is_repeated() {
            w.line(&format!("for (int r = 0; r < counts[{k}]; r++)"));
            w.line("{");
            w.indent();
            cs_enter(w, "$\"[{read}]\"", &f.ty);
            let ty = cs_field_type(&f.ty, &Occurrence::Required, opts);
            w.line(&format!("{ty} item = default!;"));
            emit_cs_decode_field(
                w,
                &f.ty,
                "item",
                &f.constraints,
                &f.name,
                &Occurrence::Required,
                opts,
            );
            w.line(&format!("{local}.Add(item);"));
            cs_leave(w);
            w.line("read++;");
            w.dedent();
            w.line("}");
        } else {
            let opt = matches!(f.occurrence, Occurrence::Optional);
            if opt {
                w.line(&format!("if (counts[{k}] > 0)"));
                w.line("{");
                w.indent();
            }
            cs_enter(w, "$\"[{read}]\"", &f.ty);
            emit_cs_decode_field(
                w,
                &f.ty,
                &local,
                &f.constraints,
                &f.name,
                &f.occurrence,
                opts,
            );
            cs_leave(w);
            w.line("read++;");
            if opt {
                w.dedent();
                w.line("}");
            }
        }
    }
    w.line("reader.ReadEndArray();");
    w.line(&format!("return new {type_name}"));
    w.line("{");
    w.indent();
    for f in &s.fields {
        w.line(&format!(
            "{} = {},",
            to_pascal_case(&f.name),
            cs_local(&f.name)
        ));
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
}

/// A record with a repeated member (`[primary, * extension, payload]`), in
/// CBOR: the member's items go inline, and the array's length says how many
/// there are (dgtlrift/cddlc#134).
fn emit_record_cbor_repeated(
    w: &mut IndentWriter,
    s: &StructDef,
    ri: usize,
    type_name: &str,
    opts: &CodegenOptions,
) {
    let rf = &s.fields[ri];
    let rp = to_pascal_case(&rf.name);
    let fixed = s.fields.len() - 1;
    w.line("public void Encode(CborWriter writer)");
    w.line("{");
    w.indent();
    emit_cs_repeat_check(
        w,
        type_name,
        rf,
        &format!("this.{rp}.Count"),
        "InvalidOperationException",
    );
    if let Some(tag) = s.tagged {
        w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
    }
    w.line(&format!(
        "writer.WriteStartArray({fixed} + this.{rp}.Count);"
    ));
    for f in &s.fields {
        let expr = format!("this.{}", to_pascal_case(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!("foreach (var item in {expr})"));
            w.line("{");
            w.indent();
            emit_cs_encode_typeref(w, &f.ty, "item", opts);
            w.dedent();
            w.line("}");
        } else {
            emit_cs_encode_value(w, &f.ty, &expr, &f.occurrence, opts);
        }
    }
    w.line("writer.WriteEndArray();");
    w.dedent();
    w.line("}");
    w.blank();

    // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).

    w.line(&format!(

        "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"

    ));

    w.blank();

    w.line(&format!(
        "public static {type_name} Decode(CborReader reader)"
    ));
    w.line("{");
    w.indent();
    if let Some(tag) = s.tagged {
        w.line("var tag = reader.ReadTag();");
        w.line(&format!(
            "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
            tag.0
        ));
    }
    for f in &s.fields {
        let ty = cs_field_type(&f.ty, &f.occurrence, opts);
        let local = cs_local(&f.name);
        let def = cs_default_value(&f.ty, &f.occurrence, opts);
        w.line(&format!("{ty} {local} = {def};"));
    }
    // Count the items first, on a copy of the array's encoding.
    w.line("var encoded = reader.ReadEncodedValue();");
    w.line("var probe = new CborReader(encoded, reader.ConformanceMode);");
    w.line("probe.ReadStartArray();");
    w.line("int count = 0;");
    w.line("while (probe.PeekState() != CborReaderState.EndArray) { probe.SkipValue(); count++; }");
    w.line("reader = new CborReader(encoded, reader.ConformanceMode);");
    w.line(&format!(
        "if (count < {fixed}) throw Cddl_.Fail({});",
        q_lit(&format!("at least {fixed} items ({type_name})"))
    ));
    w.line(&format!("int reps = count - {fixed};"));
    emit_cs_repeat_check(w, type_name, rf, "reps", "CborContentException");
    w.line("reader.ReadStartArray();");
    w.line("int read = 0;");
    for f in &s.fields {
        let local = cs_local(&f.name);
        if f.occurrence.is_repeated() {
            w.line("for (int k = 0; k < reps; k++)");
            w.line("{");
            w.indent();
            cs_enter(w, "$\"[{read}]\"", &f.ty);
            w.line(&format!("{local}.Add({});", cs_decode_expr(&f.ty, opts)));
            cs_leave(w);
            w.line("read++;");
            w.dedent();
            w.line("}");
        } else {
            cs_enter(w, "$\"[{read}]\"", &f.ty);
            emit_cs_decode_field(
                w,
                &f.ty,
                &local,
                &f.constraints,
                &f.name,
                &f.occurrence,
                opts,
            );
            cs_leave(w);
            w.line("read++;");
        }
    }
    w.line("reader.ReadEndArray();");
    w.line(&format!("return new {type_name}"));
    w.line("{");
    w.indent();
    for f in &s.fields {
        w.line(&format!(
            "{} = {},",
            to_pascal_case(&f.name),
            cs_local(&f.name)
        ));
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
}

/// A record with a repeated member, in JSON: its items go inline, and the
/// array's length says how many there are (dgtlrift/cddlc#134).
fn emit_record_json_repeated(
    w: &mut IndentWriter,
    s: &StructDef,
    ri: usize,
    type_name: &str,
    opts: &CodegenOptions,
) {
    let rf = &s.fields[ri];
    let fixed = s.fields.len() - 1;
    w.line(&format!(
        "public sealed class {type_name}JsonConverter : JsonConverter<{type_name}>"
    ));
    w.line("{");
    w.indent();
    w.line(&format!(
        "public override {type_name} Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)"
    ));
    w.line("{");
    w.indent();
    w.line("using var doc = JsonDocument.ParseValue(ref reader);");
    w.line("var a = doc.RootElement;");
    w.line(&format!(
        "if (a.ValueKind != JsonValueKind.Array || a.GetArrayLength() < {fixed})"
    ));
    w.line(&format!(
        "    throw new JsonException({});",
        q_lit(&format!(
            "{type_name}: expected an array of at least {fixed} items"
        ))
    ));
    w.line(&format!("int reps = a.GetArrayLength() - {fixed};"));
    emit_cs_repeat_check(w, type_name, rf, "reps", "JsonException");
    let local = cs_local(&rf.name);
    w.line(&format!(
        "var {local} = {};",
        cs_default_value(&rf.ty, &rf.occurrence, opts).trim()
    ));
    w.line(&format!(
        "for (int k = 0; k < reps; k++) {local}.Add({});",
        cs_json_from_element(&rf.ty, &format!("a[{ri} + k]"), opts)
    ));
    w.line(&format!("return new {type_name}"));
    w.line("{");
    w.indent();
    for (i, f) in s.fields.iter().enumerate() {
        let pname = to_pascal_case(&f.name);
        if i == ri {
            w.line(&format!("{pname} = {local},"));
        } else {
            let el = if i < ri {
                format!("a[{i}]")
            } else {
                format!("a[{} + reps]", i - 1)
            };
            w.line(&format!(
                "{pname} = {},",
                cs_json_from_element(&f.ty, &el, opts)
            ));
        }
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "public override void Write(Utf8JsonWriter writer, {type_name} value, JsonSerializerOptions options)"
    ));
    w.line("{");
    w.indent();
    emit_cs_repeat_check(
        w,
        type_name,
        rf,
        &format!("value.{}.Count", to_pascal_case(&rf.name)),
        "JsonException",
    );
    w.line("writer.WriteStartArray();");
    for f in &s.fields {
        let expr = format!("value.{}", to_pascal_case(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "foreach (var item in {expr}) {}",
                cs_json_write_stmt(&f.ty, "item", opts)
            ));
        } else {
            w.line(&cs_json_write_stmt(&f.ty, &expr, opts));
        }
    }
    w.line("writer.WriteEndArray();");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// The JSON value kind a primitive's value has, as a C# condition on `x`;
/// None when any will do, or a named type, whose decoding checks it
/// (dgtlrift/cddlc#134).
fn cs_json_kind_test(ty: &TypeRef, x: &str) -> Option<String> {
    match cs_base(ty) {
        TypeRef::Primitive(p) => match p {
            Primitive::Tstr | Primitive::Bstr => {
                Some(format!("{x}.ValueKind == JsonValueKind.String"))
            }
            Primitive::Uint
            | Primitive::Int
            | Primitive::Float16
            | Primitive::Float32
            | Primitive::Float64
            | Primitive::Float => Some(format!("{x}.ValueKind == JsonValueKind.Number")),
            Primitive::Bool => Some(format!(
                "({x}.ValueKind == JsonValueKind.True || {x}.ValueKind == JsonValueKind.False)"
            )),
            Primitive::Null | Primitive::Undefined => {
                Some(format!("{x}.ValueKind == JsonValueKind.Null"))
            }
            Primitive::Any => None,
        },
        _ => None,
    }
}

/// A record matched by type, in JSON (dgtlrift/cddlc#134): every present item,
/// in order; `CddlMatch_.Match` says which items each member takes, an item
/// fitting a member when it reads as the member's type and meets its controls.
fn emit_record_json_matched(
    w: &mut IndentWriter,
    s: &StructDef,
    type_name: &str,
    opts: &CodegenOptions,
) {
    w.line(&format!(
        "public sealed class {type_name}JsonConverter : JsonConverter<{type_name}>"
    ));
    w.line("{");
    w.indent();
    // Whether a JSON value is a value of member m.
    w.line("static bool FitMember(JsonElement x, int m)");
    w.line("{");
    w.indent();
    w.line("switch (m)");
    w.line("{");
    w.indent();
    for (k, f) in s.fields.iter().enumerate() {
        w.line(&format!("case {k}:"));
        w.line("{");
        w.indent();
        if let Some(test) = cs_json_kind_test(&f.ty, "x") {
            w.line(&format!("if (!({test})) return false;"));
        }
        if !matches!(
            cs_base(&f.ty),
            TypeRef::Primitive(Primitive::Null | Primitive::Undefined)
        ) {
            w.line(&format!(
                "var v = {};",
                cs_json_from_element(&f.ty, "x", opts)
            ));
            emit_cs_validation(w, &f.constraints, "v", &f.name, &f.ty, opts);
        }
        w.line("return true;");
        w.dedent();
        w.line("}");
    }
    w.line("default: return false;");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "public override {type_name} Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)"
    ));
    w.line("{");
    w.indent();
    w.line("using var doc = JsonDocument.ParseValue(ref reader);");
    w.line("var a = doc.RootElement;");
    w.line("if (a.ValueKind != JsonValueKind.Array)");
    w.line(&format!(
        "    throw new JsonException({});",
        q_lit(&format!("{type_name}: expected an array"))
    ));
    w.line("int n = a.GetArrayLength();");
    w.line(&format!(
        "var counts = CddlMatch_.Match({}, n, (m, i) =>",
        cs_match_bounds(s)
    ));
    w.line("{");
    w.line("    try { return FitMember(a[i], m); }");
    w.line("    catch (Exception e) when (e is JsonException or InvalidOperationException or FormatException");
    w.line("                              or OverflowException or JsonValidationException) { return false; }");
    w.line("}, out int stuck);");
    w.line("if (counts is null)");
    w.line(&format!(
        "    throw new JsonException(stuck >= n ? {} : $\"{type_name}: item {{stuck}} is an item no member takes\");",
        q_lit(&format!("{type_name}: too few items"))
    ));
    w.line("int pos = 0;");
    for (k, f) in s.fields.iter().enumerate() {
        let local = cs_local(&f.name);
        let ty = cs_field_type(&f.ty, &f.occurrence, opts);
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "var {local} = {};",
                cs_default_value(&f.ty, &f.occurrence, opts).trim()
            ));
            w.line(&format!(
                "for (int r = 0; r < counts[{k}]; r++) {local}.Add({});",
                cs_json_from_element(&f.ty, "a[pos++]", opts)
            ));
        } else if matches!(f.occurrence, Occurrence::Optional) {
            if cs_optional_nil(&f.ty, &f.occurrence) {
                w.line(&format!(
                    "{ty} {local} = counts[{k}] > 0 ? DBNull.Value : null;"
                ));
            } else {
                w.line(&format!(
                    "{ty} {local} = counts[{k}] > 0 ? ({ty}){} : null;",
                    cs_json_from_element(&f.ty, "a[pos]", opts)
                ));
            }
            w.line(&format!("pos += counts[{k}];"));
        } else {
            w.line(&format!(
                "var {local} = {};",
                cs_json_from_element(&f.ty, "a[pos++]", opts)
            ));
        }
    }
    w.line(&format!("return new {type_name}"));
    w.line("{");
    w.indent();
    for f in &s.fields {
        w.line(&format!(
            "{} = {},",
            to_pascal_case(&f.name),
            cs_local(&f.name)
        ));
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "public override void Write(Utf8JsonWriter writer, {type_name} value, JsonSerializerOptions options)"
    ));
    w.line("{");
    w.indent();
    for f in s.fields.iter().filter(|f| f.occurrence.is_repeated()) {
        emit_cs_repeat_check(
            w,
            type_name,
            f,
            &format!("value.{}.Count", to_pascal_case(&f.name)),
            "JsonException",
        );
    }
    w.line("writer.WriteStartArray();");
    for f in &s.fields {
        let expr = format!("value.{}", to_pascal_case(&f.name));
        if f.occurrence.is_repeated() {
            w.line(&format!(
                "foreach (var item in {expr}) {}",
                cs_json_write_stmt(&f.ty, "item", opts)
            ));
        } else if matches!(f.occurrence, Occurrence::Optional) {
            w.line(&format!(
                "if ({expr} is not null) {}",
                cs_json_write_stmt(&f.ty, &cs_present_expr(&f.ty, &expr, opts), opts)
            ));
        } else {
            w.line(&cs_json_write_stmt(&f.ty, &expr, opts));
        }
    }
    w.line("writer.WriteEndArray();");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// System.Text.Json writes a class as an object, so a record gets a converter:
/// a JSON array of its members' values, in order, optional ones at the end
/// left off when absent.
fn emit_record_json_converter(
    w: &mut IndentWriter,
    s: &StructDef,
    type_name: &str,
    opts: &CodegenOptions,
) {
    if cddlc_codegen::record_backtracks(s) {
        emit_record_json_matched(w, s, type_name, opts);
        return;
    }
    if let Some(ri) = cddlc_codegen::record_repeated(s) {
        emit_record_json_repeated(w, s, ri, type_name, opts);
        return;
    }
    let optional: Vec<_> = s
        .fields
        .iter()
        .filter(|f| matches!(f.occurrence, Occurrence::Optional))
        .collect();
    let required = s.fields.len() - optional.len();
    let total = s.fields.len();
    w.line(&format!(
        "public sealed class {type_name}JsonConverter : JsonConverter<{type_name}>"
    ));
    w.line("{");
    w.indent();
    w.line(&format!(
        "public override {type_name} Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)"
    ));
    w.line("{");
    w.indent();
    w.line("using var doc = JsonDocument.ParseValue(ref reader);");
    w.line("var a = doc.RootElement;");
    w.line(&format!(
        "if (a.ValueKind != JsonValueKind.Array || a.GetArrayLength() < {required} || a.GetArrayLength() > {total})"
    ));
    w.line(&format!(
        "    throw new JsonException({});",
        q_lit(&format!(
            "{type_name}: expected an array of {required} to {total} items"
        ))
    ));
    w.line("int n = a.GetArrayLength();");
    w.line(&format!("return new {type_name}"));
    w.line("{");
    w.indent();
    // One optional member before required ones: present when the array holds
    // every member; those after it move down one when it's absent
    // (dgtlrift/cddlc#134).
    let before = cddlc_codegen::record_optionals_before(s);
    for (i, f) in s.fields.iter().enumerate() {
        let ty = cs_field_type(&f.ty, &f.occurrence, opts);
        let pname = to_pascal_case(&f.name);
        let el = match &before {
            Some(b) if b[i] > 0 => {
                let x = required + b[i];
                format!("a[n >= {x} ? {i} : {i} - ({x} - n)]")
            }
            _ => format!("a[{i}]"),
        };
        let present = match &before {
            Some(b) => format!("n > {}", required + b[i]),
            None => format!("n > {i}"),
        };
        match f.occurrence {
            // Present: its null is there (dgtlrift/cddlc#266).
            Occurrence::Optional if cs_optional_nil(&f.ty, &f.occurrence) => w.line(&format!(
                "{pname} = {present} ? ({el}.ValueKind == JsonValueKind.Null ? DBNull.Value : throw new JsonException(\"expected null\")) : null,"
            )),
            Occurrence::Optional => w.line(&format!(
                "{pname} = {present} ? ({ty}){} : null,",
                cs_json_from_element(&f.ty, &el, opts)
            )),
            Occurrence::Required => w.line(&format!(
                "{pname} = {},",
                cs_json_from_element(&f.ty, &el, opts)
            )),
            _ => w.line(&format!("{pname} = {el}.Deserialize<{ty}>(options)!,")),
        }
    }
    w.dedent();
    w.line("};");
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!(
        "public override void Write(Utf8JsonWriter writer, {type_name} value, JsonSerializerOptions options)"
    ));
    w.line("{");
    w.indent();
    for pair in optional.windows(2) {
        w.line(&format!(
            "if (value.{} is not null && value.{} is null) throw new JsonException({});",
            to_pascal_case(&pair[1].name),
            to_pascal_case(&pair[0].name),
            q_lit(&format!(
                "{type_name}.{}: set, but an optional member before it isn't",
                pair[1].name
            ))
        ));
    }
    w.line("writer.WriteStartArray();");
    for f in &s.fields {
        let pname = to_pascal_case(&f.name);
        let expr = format!("value.{pname}");
        match f.occurrence {
            Occurrence::Optional => w.line(&format!(
                "if ({expr} is not null) {}",
                cs_json_write_stmt(&f.ty, &cs_present_expr(&f.ty, &expr, opts), opts)
            )),
            Occurrence::Required => w.line(&cs_json_write_stmt(&f.ty, &expr, opts)),
            _ => w.line(&format!(
                "JsonSerializer.Serialize(writer, {expr}, options);"
            )),
        }
    }
    w.line("writer.WriteEndArray();");
    w.dedent();
    w.line("}");
    w.dedent();
    w.line("}");
}

/// `Encode` for a map whose entries aren't in a fixed order (a table, other
/// entries): with `--dcbor`, it writes them to its own writer and passes them
/// on sorted (dgtlrift/cddlc#506). The body that follows is `EncodeEntries`.
fn emit_cs_encode_head(w: &mut IndentWriter, sorted: bool) {
    if sorted {
        w.line("public void Encode(CborWriter writer)");
        w.line("{");
        w.indent();
        w.line("var inner = new CborWriter(CborConformanceMode.Lax);");
        w.line("EncodeEntries(inner);");
        w.line("writer.WriteEncodedValue(Cddl_.DcborSorted(inner.Encode()));");
        w.dedent();
        w.line("}");
        w.blank();
        w.line("private void EncodeEntries(CborWriter writer)");
    } else {
        w.line("public void Encode(CborWriter writer)");
    }
}

fn emit_struct_encode(w: &mut IndentWriter, s: &StructDef, opts: &CodegenOptions) {
    if opts.is_json() {
        w.line("public byte[] ToJson()");
        w.indent();
        w.line("=> JsonSerializer.SerializeToUtf8Bytes(this);");
        w.dedent();
        return;
    }

    let required = s
        .fields
        .iter()
        .filter(|f| !matches!(f.occurrence, Occurrence::Optional))
        .count();
    let present: String = s
        .fields
        .iter()
        .filter(|f| matches!(f.occurrence, Occurrence::Optional))
        .map(|f| format!(" + (this.{} is not null ? 1 : 0)", to_pascal_case(&f.name)))
        .collect();

    emit_cs_encode_head(
        w,
        opts.dcbor && (s.rest.is_some() || !s.more_rests.is_empty()),
    );
    w.line("{");
    w.indent();

    // Tag
    if let Some(tag) = s.tagged {
        w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
    }

    // dCBOR: sort fields by key
    let fields: Vec<_> = if opts.dcbor {
        let mut fs: Vec<_> = s.fields.iter().collect();
        fs.sort_by(|a, b| cddlc_codegen::dcbor_key_order(a, b));
        fs
    } else {
        s.fields.iter().collect()
    };

    let rest_count: String = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| format!(" + this.{}.Count", to_pascal_case(&r.name)))
        .collect();
    w.line(&format!(
        "writer.WriteStartMap({required}{present}{rest_count});"
    ));
    for f in &fields {
        let expr = format!("this.{}", to_pascal_case(&f.name));
        // An absent optional member is left out of the map.
        if matches!(f.occurrence, Occurrence::Optional) {
            w.line(&format!("if ({expr} is not null)"));
            w.line("{");
            w.indent();
            w.line(&cs_key_write(&f.key));
            emit_cs_encode_typeref(w, &f.ty, &cs_present_expr(&f.ty, &expr, opts), opts);
            w.dedent();
            w.line("}");
        } else {
            w.line(&cs_key_write(&f.key));
            emit_cs_encode_value(w, &f.ty, &expr, &f.occurrence, opts);
        }
    }
    for r in s.rest.iter().chain(&s.more_rests) {
        let named: Vec<String> = s
            .fields
            .iter()
            .filter_map(|f| match &f.key {
                cddlc_ir::FieldKey::Text(t) => Some(format!("{}", q_lit(&t.as_str()))),
                _ => None,
            })
            .collect();
        w.line(&format!(
            "foreach (var kv in this.{})",
            to_pascal_case(&r.name)
        ));
        w.line("{");
        w.indent();
        if !named.is_empty() && text_rest(r) {
            w.line(&format!(
                "if (Array.IndexOf(new[] {{ {} }}, kv.Key) >= 0) throw new CborContentException($\"Other entry {{kv.Key}} is a named member's key\");",
                named.join(", ")
            ));
        }
        if text_rest(r) {
            w.line("writer.WriteTextString(kv.Key);");
        } else {
            emit_cs_encode_value(w, &r.key_ty, "kv.Key", &Occurrence::Required, opts);
        }
        emit_cs_encode_value(w, &r.val_ty, "kv.Value", &Occurrence::Required, opts);
        w.dedent();
        w.line("}");
    }
    w.line("writer.WriteEndMap();");

    w.dedent();
    w.line("}");
}

fn emit_struct_decode(
    w: &mut IndentWriter,
    module: &IrModule,
    s: &StructDef,
    opts: &CodegenOptions,
) {
    let type_name = to_pascal_case(&s.name);

    if opts.is_json() {
        // A member pinned to a literal (`type: "javascript"`) must hold it, so
        // a choice of maps tells its alternatives apart (dgtlrift/cddlc#157).
        let pinned: Vec<(String, String)> = s
            .fields
            .iter()
            .filter(|f| matches!(f.occurrence, Occurrence::Required))
            .filter_map(|f| {
                f.constraints.iter().find_map(|c| match c {
                    Constraint::Eq(cddlc_ir::LiteralValue::Text(t)) => {
                        Some((to_pascal_case(&f.name), format!("{}", q_lit(&t.as_str()))))
                    }
                    Constraint::Eq(cddlc_ir::LiteralValue::Uint(n)) => {
                        Some((to_pascal_case(&f.name), format!("{n}UL")))
                    }
                    Constraint::Eq(cddlc_ir::LiteralValue::Int(n)) => {
                        Some((to_pascal_case(&f.name), format!("{n}L")))
                    }
                    _ => None,
                })
            })
            .collect();
        // Members with constraints to check, as CBOR checks them on decode.
        let checked: Vec<&cddlc_ir::FieldDef> = s
            .fields
            .iter()
            .filter(|f| matches!(f.occurrence, Occurrence::Required | Occurrence::Optional))
            .filter(|f| {
                f.constraints
                    .iter()
                    .any(|c| cs_constraint_check(c, "x", &f.ty).is_some())
            })
            .collect();
        w.line(&format!("public static {type_name} FromJson(byte[] data)"));
        if pinned.is_empty() && checked.is_empty() {
            w.indent();
            w.line(&format!(
                "=> JsonSerializer.Deserialize<{type_name}>(data)!;"
            ));
            w.dedent();
            return;
        }
        w.line("{");
        w.indent();
        w.line(&format!(
            "var v = JsonSerializer.Deserialize<{type_name}>(data)!;"
        ));
        for (prop, lit) in pinned {
            w.line(&format!(
                "if (!Equals(v.{prop}, {lit})) throw new JsonException({});",
                q_lit(&format!("{type_name}.{prop}: must be {lit}"))
            ));
        }
        for f in checked {
            let prop = format!("v.{}", to_pascal_case(&f.name));
            if matches!(f.occurrence, Occurrence::Optional) {
                w.line(&format!("if ({prop} is not null)"));
                w.line("{");
                w.indent();
                emit_cs_validation(
                    w,
                    &f.constraints,
                    &cs_present_expr(&f.ty, &prop, opts),
                    &f.name,
                    &f.ty,
                    opts,
                );
                w.dedent();
                w.line("}");
            } else {
                emit_cs_validation(w, &f.constraints, &prop, &f.name, &f.ty, opts);
            }
        }
        w.line("return v;");
        w.dedent();
        w.line("}");
        return;
    }

    // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).

    w.line(&format!(

        "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"

    ));

    w.blank();

    w.line(&format!(
        "public static {type_name} Decode(CborReader reader)"
    ));
    w.line("{");
    w.indent();

    // Tag verification
    if let Some(tag) = s.tagged {
        w.line(&format!("var tag = reader.ReadTag();"));
        w.line(&format!(
            "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
            tag.0
        ));
    }

    // Declare locals
    for f in &s.fields {
        let ty = cs_field_type(&f.ty, &f.occurrence, opts);
        let local = cs_local(&f.name);
        let def = cs_default_value(&f.ty, &f.occurrence, opts);
        w.line(&format!("{ty} {local} = {def};"));
    }
    // Whether each required member was read: a map without one is invalid,
    // not one with a default value.
    let required: Vec<&cddlc_ir::FieldDef> = s
        .fields
        .iter()
        .filter(|f| matches!(f.occurrence, Occurrence::Required))
        .collect();
    for (i, _) in required.iter().enumerate() {
        w.line(&format!("bool have{i} = false;"));
    }
    let several = !s.more_rests.is_empty();
    if several {
        w.line(&format!(
            "var order = new List<({} Member, object Key)>();",
            wire_order_names(module, s).member
        ));
    }
    for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        let key = rest_key_cs(r, opts);
        let name = if several {
            format!("rest{i}")
        } else {
            "rest".into()
        };
        w.line(&format!(
            "var {name} = new Dictionary<{key}, {}>({});",
            cs_typeref(&r.val_ty, opts),
            cs_dictionary_comparer(&key)
        ));
    }
    w.blank();

    w.line("var length = reader.ReadStartMap();");
    w.line("var count  = length ?? int.MaxValue;");
    w.line("for (int i = 0; i < count; i++)");
    w.line("{");
    w.indent();
    w.line("if (length == null && reader.PeekState() == CborReaderState.EndMap) break;");
    // A map with integer keys (`1 => tstr`) reads each key as text or an
    // integer (dgtlrift/cddlc#176).
    // Other entries with typed keys: the key's encoding is read once, matched
    // against the members, and decoded as the key type if none has it
    // (dgtlrift/cddlc#136).
    let typed_rest = s.rest.as_ref().filter(|r| several || !text_rest(r));
    let int_keys = cddlc_codegen::has_int_keys(s) || typed_rest.is_some();
    if several {
        // Any key, its step in a path its diagnostic notation (dgtlrift/cddlc#136).
        w.line("var keyBytes = reader.ReadEncodedValue();");
        w.line("object key = Cddl_.KeyOf(new CborReader(keyBytes, reader.ConformanceMode));");
    } else if typed_rest.is_some() {
        w.line("var keyBytes = reader.ReadEncodedValue();");
        w.line("var keyReader = new CborReader(keyBytes, reader.ConformanceMode);");
        w.line("object key = keyReader.PeekState() == CborReaderState.TextString ? keyReader.ReadTextString() : keyReader.ReadInt64();");
    } else if int_keys {
        w.line("object key = reader.PeekState() == CborReaderState.TextString ? reader.ReadTextString() : reader.ReadInt64();");
    } else {
        w.line("var key = reader.ReadTextString();");
    }
    w.line("switch (key)");
    w.line("{");
    w.indent();

    for f in &s.fields {
        let local = cs_local(&f.name);
        match &f.key {
            cddlc_ir::FieldKey::Text(t) => w.line(&format!("case {}:", q_lit(&t.as_str()))),
            cddlc_ir::FieldKey::Int(n) => w.line(&format!("case {n}L:")),
            cddlc_ir::FieldKey::Uint(n) => w.line(&format!("case {}L:", (*n).min(i64::MAX as u64))),
        }
        w.indent();
        cs_enter(
            w,
            &format!("{}", q_lit(&cddlc_codegen::path_step(&f.key, false))),
            &f.ty,
        );
        emit_cs_decode_field(
            w,
            &f.ty,
            &local,
            &f.constraints,
            &f.name,
            &f.occurrence,
            opts,
        );
        cs_leave(w);
        if let Some(i) = required.iter().position(|r| std::ptr::eq(*r, f)) {
            w.line(&format!("have{i} = true;"));
        }
        w.line("break;");
        w.dedent();
    }

    // Other keys: the map's other entries, or unknown fields to skip.
    w.line("default:");
    w.indent();
    match &s.rest {
        Some(_) if several => emit_routed_rests(w, module, s, opts),
        Some(r) if typed_rest.is_some() => {
            w.line(&format!(
                "static {} DecodeKey(CborReader reader) => {};",
                rest_key_cs(r, opts),
                cs_decode_expr(&r.key_ty, opts)
            ));
            // A key of another type is a member the type doesn't have, as a
            // struct's unknown member is (dgtlrift/cddlc#318).
            w.line(&format!(
                "var restKey = Cddl_.OtherKey(() => DecodeKey(new CborReader(keyBytes, reader.ConformanceMode)), {}, Cddl_.Seg(key));",
                q_lit(&format!("no other members ({})", to_pascal_case(&s.name)))
            ));
            cs_enter(w, "Cddl_.Seg(key)", &r.val_ty);
            w.line(&format!(
                "rest[restKey] = {};",
                cs_decode_expr(&r.val_ty, opts)
            ));
            cs_leave(w);
        }
        Some(r) if int_keys => {
            cs_enter(w, "Cddl_.Seg(key)", &r.val_ty);
            w.line(&format!(
                "if (key is string textKey) rest[textKey] = {}; else throw Cddl_.Fail({});",
                cs_decode_expr(&r.val_ty, opts),
                q_lit(&format!("no other members ({})", to_pascal_case(&s.name)))
            ));
            cs_leave(w);
        }
        Some(r) => {
            cs_enter(w, "Cddl_.Seg(key)", &r.val_ty);
            w.line(&format!("rest[key] = {};", cs_decode_expr(&r.val_ty, opts)));
            cs_leave(w);
        }
        // A map has only the members its schema gives it (dgtlrift/cddlc#102).
        None => w.line(&format!(
            "throw Cddl_.Fail({}, Cddl_.Seg(key));",
            q_lit(&format!("no other members ({})", to_pascal_case(&s.name)))
        )),
    }
    // After a `throw`, a `break` is unreachable code (warning CS0162).
    if s.rest.is_some() && !several {
        w.line("break;");
    }
    w.dedent();

    w.dedent();
    w.line("}"); // switch
    w.dedent();
    w.line("}"); // for
    w.line("reader.ReadEndMap();");
    if several {
        for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            let min = cddlc_ir::member_bounds(&r.occurrence).0;
            if min > 0 {
                w.line(&format!(
                    "if (rest{i}.Count < {min}) throw Cddl_.Fail({});",
                    q_lit(&format!(
                        "at least {min} entries for '{}' ({type_name})",
                        r.name
                    ))
                ));
            }
        }
    }
    for (i, f) in required.iter().enumerate() {
        w.line(&format!(
            "if (!have{i}) throw Cddl_.Fail({});",
            q_lit(&format!(
                "member '{}' ({type_name})",
                cddlc_codegen::field_key_json(&f.key)
            ))
        ));
    }
    w.blank();

    w.line(&format!("return new {type_name}"));
    w.line("{");
    w.indent();
    for f in &s.fields {
        let pname = to_pascal_case(&f.name);
        let local = cs_local(&f.name);
        w.line(&format!("{pname} = {local},"));
    }
    if several {
        for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
            w.line(&format!("{} = rest{i},", to_pascal_case(&r.name)));
        }
        w.line(&format!("{} = order,", wire_order_names(module, s).order));
    } else if let Some(r) = &s.rest {
        w.line(&format!("{} = rest,", to_pascal_case(&r.name)));
    }
    w.dedent();
    w.line("};");

    w.dedent();
    w.line("}");
}

/// The names a map with several computed members gets for its other entries'
/// wire order (dgtlrift/cddlc#136): its nested member enum and entry record,
/// its order property and walk method; with a `Cddlc` prefix if the class or
/// the schema takes them (a nested type would hide a schema type of its name).
struct WireOrderNames {
    member: String,
    entry: String,
    order: String,
    others: String,
}

fn wire_order_names(module: &IrModule, s: &StructDef) -> WireOrderNames {
    let mut taken: Vec<String> = s
        .fields
        .iter()
        .map(|f| to_pascal_case(&f.name))
        .chain(
            s.rest
                .iter()
                .chain(&s.more_rests)
                .map(|r| to_pascal_case(&r.name)),
        )
        .collect();
    taken.push(to_pascal_case(&s.name));
    taken.extend(["Default", "Encode", "Decode"].map(String::from));
    let types: Vec<String> = module.types.keys().map(|t| to_pascal_case(t)).collect();
    let name = |n: &str| {
        if taken.iter().chain(&types).any(|t| t == n) {
            format!("Cddlc{n}")
        } else {
            n.to_string()
        }
    };
    WireOrderNames {
        member: name("OtherMember"),
        entry: name("Other"),
        order: name("OtherOrder"),
        others: name("Others"),
    }
}

/// A map with several computed members' types for its other entries' wire
/// order, its order property, and its walk over them, with the member each
/// went to (dgtlrift/cddlc#136).
fn emit_wire_order(w: &mut IndentWriter, s: &StructDef, n: &WireOrderNames) {
    let members: Vec<String> = s
        .rest
        .iter()
        .chain(&s.more_rests)
        .map(|r| to_pascal_case(&r.name))
        .collect();
    w.line("/// <summary>A computed member, in the wire order.</summary>");
    w.line(&format!(
        "public enum {} {{ {} }}",
        n.member,
        members.join(", ")
    ));
    w.blank();
    w.line("/// <summary>An other entry: the computed member it went to, its key and its value.</summary>");
    w.line(&format!(
        "public sealed record {}({} Member, object Key, object? Value);",
        n.entry, n.member
    ));
    w.blank();
    w.line("/// <summary>The order the other entries were decoded in: the member each went to");
    w.line(&format!(
        "/// and its key; see <see cref=\"{}\"/>. Leave it empty when building a value.</summary>",
        n.others
    ));
    w.line(&format!(
        "public List<({} Member, object Key)> {} {{ get; set; }} = new();",
        n.member, n.order
    ));
    w.blank();
    w.line("/// <summary>The other entries in the order they were decoded, with the computed");
    w.line("/// member each went to; then any others, each member's in turn.</summary>");
    w.line(&format!("public List<{}> {}()", n.entry, n.others));
    w.line("{");
    w.indent();
    w.line(&format!(
        "System.Collections.IDictionary[] lists = {{ {} }};",
        members.join(", ")
    ));
    w.line(&format!("var output = new List<{}>();", n.entry));
    w.line(&format!(
        "var seen = new HashSet<({}, object)>();",
        n.member
    ));
    w.line(&format!("foreach (var (m, k) in {})", n.order));
    w.line("{");
    w.line("    var d = lists[(int)m];");
    w.line(&format!(
        "    if (d.Contains(k) && seen.Add((m, k))) output.Add(new {}(m, k, d[k]));",
        n.entry
    ));
    w.line("}");
    w.line("for (var i = 0; i < lists.Length; i++)");
    w.line("{");
    w.line("    foreach (System.Collections.DictionaryEntry e in lists[i])");
    w.line(&format!(
        "        if (!seen.Contains((({})i, e.Key))) output.Add(new {}(({})i, e.Key, e.Value));",
        n.member, n.entry, n.member
    ));
    w.line("}");
    w.line("return output;");
    w.dedent();
    w.line("}");
    w.blank();
}

/// The `default:` case for several members with computed keys: an entry no
/// named member takes goes to the first of them, in schema order, whose key
/// type it matches and that has room for it (dgtlrift/cddlc#136); one no member
/// takes is an error.
fn emit_routed_rests(
    w: &mut IndentWriter,
    module: &IrModule,
    s: &StructDef,
    opts: &CodegenOptions,
) {
    let type_name = to_pascal_case(&s.name);
    let n = wire_order_names(module, s);
    for (i, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        w.line(&format!(
            "static {} DecodeKey{i}(CborReader reader) => {};",
            rest_key_cs(r, opts),
            cs_decode_expr(&r.key_ty, opts)
        ));
        let room = match cddlc_ir::member_bounds(&r.occurrence).1 {
            Some(max) => format!("rest{i}.Count < {max} && "),
            None => String::new(),
        };
        // A key that breaks the key's `.regexp` or `.size` goes on to the next
        // member (dgtlrift/cddlc#136).
        let key_ok: String = r
            .key_constraints
            .iter()
            .filter_map(|c| {
                cs_constraint_check(c, &format!("k{i}"), &TypeRef::Primitive(Primitive::Tstr))
            })
            .map(|c| format!(" && {c}"))
            .collect();
        w.line(&format!(
            "if ({room}Cddl_.TryKey(() => DecodeKey{i}(new CborReader(keyBytes, reader.ConformanceMode)), out var k{i}){key_ok})"
        ));
        w.line("{");
        w.indent();
        cs_enter(w, "Cddl_.Seg(key)", &r.val_ty);
        w.line(&format!(
            "rest{i}[k{i}] = {};",
            cs_decode_expr(&r.val_ty, opts)
        ));
        w.line(&format!(
            "order.Add(({}.{}, k{i}));",
            n.member,
            to_pascal_case(&r.name)
        ));
        cs_leave(w);
        w.line("break;");
        w.dedent();
        w.line("}");
    }
    w.line(&format!(
        "throw Cddl_.Fail({}, Cddl_.Seg(key));",
        q_lit(&format!("no other members ({type_name})"))
    ));
}

/// JSON's members with computed keys when there are several
/// (dgtlrift/cddlc#136): one extension-data property carries the other
/// entries as JSON elements. Writing puts each member's entries in turn;
/// reading gives each, in the order it was written, to the first member whose
/// key's `.regexp` and `.size` it meets and that has room for it, then checks
/// each has its fewest entries.
fn emit_routed_rests_json(
    w: &mut IndentWriter,
    s: &StructDef,
    type_name: &str,
    opts: &CodegenOptions,
) {
    let rests: Vec<_> = s.rest.iter().chain(&s.more_rests).collect();
    for r in &rests {
        w.line("/// <summary>Other entries, those the members before it don't take.</summary>");
        w.line("[JsonIgnore]");
        w.line(&format!(
            "public Dictionary<string, {}> {} {{ get; set; }} = new();",
            cs_typeref(&r.val_ty, opts),
            to_pascal_case(&r.name)
        ));
    }
    w.line("[JsonExtensionData]");
    w.line("[JsonInclude]");
    w.line("internal Dictionary<string, JsonElement>? CddlcOtherJson { get; set; }");
    let named: Vec<String> = s
        .fields
        .iter()
        .map(|f| q_lit(&cddlc_codegen::field_key_json(&f.key)))
        .collect();
    w.line("void IJsonOnSerializing.OnSerializing()");
    w.line("{");
    w.indent();
    w.line("CddlcOtherJson = new();");
    for r in &rests {
        let pname = to_pascal_case(&r.name);
        w.line(&format!("foreach (var kv in {pname})"));
        w.line("{");
        w.indent();
        // A named member's key isn't one of the other entries: it would be
        // written twice.
        if !named.is_empty() {
            w.line(&format!(
                "if (kv.Key is {}) throw new JsonException($\"{type_name}: other entry '{{kv.Key}}' is a named member's key\");",
                named.join(" or ")
            ));
        }
        w.line(&format!(
            "CddlcOtherJson[kv.Key] = JsonDocument.Parse({}).RootElement.Clone();",
            cs_json_to_bytes(&r.val_ty, "kv.Value", opts)
        ));
        w.dedent();
        w.line("}");
    }
    w.dedent();
    w.line("}");
    w.line("void IJsonOnDeserialized.OnDeserialized()");
    w.line("{");
    w.indent();
    for r in &rests {
        w.line(&format!("{} = new();", to_pascal_case(&r.name)));
    }
    w.line("foreach (var kv in CddlcOtherJson ?? new())");
    w.line("{");
    w.indent();
    let mut taken_all = false;
    for r in &rests {
        let pname = to_pascal_case(&r.name);
        let mut conds: Vec<String> = Vec::new();
        if let Some(max) = cddlc_ir::member_bounds(&r.occurrence).1 {
            conds.push(format!("{pname}.Count < {max}"));
        }
        conds.extend(r.key_constraints.iter().filter_map(|c| {
            cs_constraint_check(c, "kv.Key", &TypeRef::Primitive(Primitive::Tstr))
        }));
        let read = format!(
            "{pname}[kv.Key] = {};",
            cs_json_from_element(&r.val_ty, "kv.Value", opts)
        );
        // A member that takes any key takes the rest.
        if conds.is_empty() {
            w.line(&read);
            taken_all = true;
            break;
        }
        w.line(&format!("if ({})", conds.join(" && ")));
        w.line("{");
        w.indent();
        w.line(&read);
        w.line("continue;");
        w.dedent();
        w.line("}");
    }
    if !taken_all {
        w.line(&format!(
            "throw new JsonException($\"{type_name}: no other members take '{{kv.Key}}'\");"
        ));
    }
    w.dedent();
    w.line("}");
    for r in &rests {
        let min = cddlc_ir::member_bounds(&r.occurrence).0;
        if min > 0 {
            w.line(&format!(
                "if ({}.Count < {min}) throw new JsonException({});",
                to_pascal_case(&r.name),
                q_lit(&format!(
                    "{type_name}: at least {min} entries for '{}'",
                    r.name
                ))
            ));
        }
    }
    w.line("CddlcOtherJson = null;");
    w.dedent();
    w.line("}");
}

/// Whether an integer's constraints leave it only negative values: `nint`.
fn negative_only(cs: &[Constraint]) -> bool {
    cs.iter()
        .any(|c| matches!(c, Constraint::ValueRangeInt { min: None, max: Some(m), .. } if *m < 0))
}

// ── Enum (sealed class hierarchy) ─────────────────────────────────────────────

/// A variant that is one literal value (`"ok"`, `1`, `true`, `nil`): its
/// literal as a C# expression, or `None` when the variant holds a value.
fn enum_literal(v: &cddlc_ir::EnumVariant) -> Option<String> {
    if matches!(v.ty, TypeRef::Primitive(Primitive::Null)) {
        return Some("null".into());
    }
    let TypeRef::Primitive(p) = &v.ty else {
        return None;
    };
    v.constraints.iter().find_map(|c| match c {
        Constraint::Eq(LiteralValue::Bytes(_)) => None,
        Constraint::Eq(LiteralValue::Uint(n)) if matches!(p, Primitive::Int) => {
            Some(format!("{n}L"))
        }
        Constraint::Eq(l) => Some(cs_literal(l)),
        _ => None,
    })
}

fn emit_enum(w: &mut IndentWriter, e: &EnumDef, ns: &str, opts: &CodegenOptions) {
    if opts.is_json() {
        emit_enum_json(w, e, ns, opts);
        return;
    }
    emit_doc_comment(w, e.doc.as_deref());
    if e.deprecated {
        w.line("[Obsolete]");
    }

    let type_name = to_pascal_case(&e.name);

    w.line(&format!("public abstract class {type_name}"));
    w.line("{");
    w.indent();

    // A tagged enum's variants write its tag first, as decoding reads it
    // (`#6.54(ipv6-address / ...)`, RFC 9164).
    let tag_write = e
        .tagged
        .map(|t| format!("writer.WriteTag((CborTag){}); ", t.0))
        .unwrap_or_default();
    // Sealed subclasses: a literal variant is a singleton that writes its
    // literal; any other holds a value of its type.
    for v in &e.variants {
        let vname = cddlc_codegen::csharp_variant_name(&v.name);
        w.line(&format!("public sealed class {vname} : {type_name}"));
        w.line("{");
        w.indent();
        match enum_literal(v) {
            Some(lit) => {
                w.line(&format!("public static readonly {vname} Instance = new();"));
                let TypeRef::Primitive(p) = &v.ty else {
                    unreachable!()
                };
                w.line(&format!(
                    "public override void Encode(CborWriter writer) {{ {tag_write}{}; }}",
                    cs_encode_call(p, &lit, opts)
                ));
            }
            None => {
                let ct = qualified(cs_typeref(&v.ty, opts), &v.ty, ns);
                w.line(&format!("public {ct} Value {{ get; }}"));
                w.line(&format!("public {vname}({ct} value) => Value = value;"));
                w.line("public override void Encode(CborWriter writer)");
                w.line("{");
                w.indent();
                if !tag_write.is_empty() {
                    w.line(tag_write.trim_end());
                }
                emit_cs_encode_typeref(w, &v.ty, "Value", opts);
                w.dedent();
                w.line("}");
            }
        }
        w.dedent();
        w.line("}");
        w.blank();
    }

    w.line(&format!(
        "public static {type_name} Default => {};",
        enum_variant_default(e, ns, opts)
    ));
    w.blank();

    w.line("public abstract void Encode(CborWriter writer);");
    w.blank();
    emit_choice_equality(
        w,
        &type_name,
        "() => Cddl_.Encoded(Encode)",
        "() => Cddl_.Encoded(other.Encode)",
    );

    // Decode: the first variant, in the CDDL's order, that the item matches.
    // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).
    w.line(&format!(
        "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"
    ));
    w.blank();
    w.line(&format!(
        "public static {type_name} Decode(CborReader reader)"
    ));
    w.line("{");
    w.indent();
    if let Some(tag) = e.tagged {
        w.line("var tag = reader.ReadTag();");
        w.line(&format!(
            "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
            tag.0
        ));
    }
    let choice: Vec<String> = e
        .variants
        .iter()
        .map(cddlc_codegen::cddl_variant_text)
        .collect();
    w.line(&format!(
        "return ({type_name})Cddl_.Choice(reader, {},",
        q_lit(&choice.join(" / "))
    ));
    w.indent();
    let n = e.variants.len();
    for (i, v) in e.variants.iter().enumerate() {
        let vname = cddlc_codegen::csharp_variant_name(&v.name);
        let sep = if i + 1 == n { ");" } else { "," };
        match enum_literal(v) {
            Some(_) if matches!(v.ty, TypeRef::Primitive(Primitive::Null)) =>
                w.line(&format!("r => Cddl_.ReadNull(r) ?? {vname}.Instance{sep}")),
            Some(lit) => w.line(&format!(
                "r => {} == {lit} ? {vname}.Instance : throw new CborContentException(\"not {vname}\"){sep}",
                cs_decode_expr_from(&v.ty, "r", opts)
            )),
            // A `nint` alternative takes no unsigned integer (dgtlrift/cddlc#136).
            None if matches!(v.ty, TypeRef::Primitive(Primitive::Int))
                && negative_only(&v.constraints) =>
            {
                w.line(&format!(
                    "r => r.PeekState() == CborReaderState.NegativeInteger ? new {vname}({}) : throw new CborContentException(\"not {vname}\"){sep}",
                    cs_decode_expr_from(&v.ty, "r", opts)
                ))
            }
            None => w.line(&format!("r => new {vname}({}){sep}", qualified(cs_decode_expr_from(&v.ty, "r", opts), &v.ty, ns))),
        }
    }
    if n == 0 {
        w.line(");");
    }
    w.dedent();
    w.dedent();
    w.line("}");

    w.dedent();
    w.line("}");
}

/// `expr`, a type or an expression starting with one, with a named type
/// qualified by its namespace: inside an enum, a variant class shares the
/// type's name (`Shape.Circle` holds a `Circle`) and hides it (dgtlrift/cddlc#102).
fn qualified(expr: String, ty: &TypeRef, ns: &str) -> String {
    let TypeRef::Named(n) = cs_base(ty) else {
        return expr;
    };
    let t = to_pascal_case(n);
    if expr == t || expr == format!("{t}?") {
        return format!("global::{ns}.{expr}");
    }
    if let Some(rest) = expr.strip_prefix(&format!("{t}.")) {
        return format!("global::{ns}.{t}.{rest}");
    }
    if let Some(rest) = expr.strip_prefix(&format!("new {t}(")) {
        return format!("new global::{ns}.{t}({rest}");
    }
    expr
}

// The generated namespace, set for each `generate`.
thread_local! {
    static CS_NS: std::cell::RefCell<String> = Default::default();
}

// The named types a JSON null is a value of (`sign_info_req = null`,
// RFC 9594), set for each `generate`.
thread_local! {
    static NULLABLE_TYPES: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

/// Whether `name`'s values include null: an alias of `null` or `any` (through
/// aliases), or an enum with a `nil` or `any` variant.
fn accepts_null(name: &str, module: &IrModule) -> bool {
    let mut n = name;
    for _ in 0..16 {
        match module.get(n) {
            Some(TypeDef::Alias(a)) => match &a.ty {
                TypeRef::Primitive(Primitive::Null | Primitive::Any) => return true,
                TypeRef::Named(next) => n = next.as_str(),
                _ => return false,
            },
            Some(TypeDef::Enum(e)) => {
                return e
                    .variants
                    .iter()
                    .any(|v| matches!(v.ty, TypeRef::Primitive(Primitive::Null | Primitive::Any)))
            }
            _ => return false,
        }
    }
    false
}

// The (enum, variant) pairs whose variant holds the enum again, set for each
// `generate`.
thread_local! {
    static RECURSIVE_VARIANTS: std::cell::RefCell<std::collections::HashSet<(String, String)>> = Default::default();
}

/// An enum's `Default`: its first variant that doesn't hold the enum again,
/// whose default would build itself without end (`link = next / null`;
/// dgtlrift/cddlc#224); its first if they all do.
fn enum_variant_default(e: &EnumDef, ns: &str, opts: &CodegenOptions) -> String {
    let type_name = to_pascal_case(&e.name);
    let recursive = |v: &&EnumVariant| {
        RECURSIVE_VARIANTS.with(|r| {
            r.borrow()
                .contains(&(e.name.to_string(), v.name.to_string()))
        })
    };
    let Some(v) = e
        .variants
        .iter()
        .find(|v| !recursive(v))
        .or(e.variants.first())
    else {
        return "null!".into();
    };
    let vname = cddlc_codegen::csharp_variant_name(&v.name);
    match enum_literal(v) {
        Some(_) => format!("{type_name}.{vname}.Instance"),
        None => format!(
            "new {type_name}.{vname}({})",
            qualified(cs_type_default(&v.ty, opts), &v.ty, ns)
        ),
    }
}

fn emit_enum_json(w: &mut IndentWriter, e: &EnumDef, ns: &str, opts: &CodegenOptions) {
    emit_doc_comment(w, e.doc.as_deref());
    if e.deprecated {
        w.line("[Obsolete]");
    }

    let type_name = to_pascal_case(&e.name);

    w.line(&format!(
        "[JsonConverter(typeof({type_name}JsonConverter))]"
    ));
    w.line(&format!("public abstract class {type_name}"));
    w.line("{");
    w.indent();

    for v in &e.variants {
        let vname = cddlc_codegen::csharp_variant_name(&v.name);
        w.line(&format!("public sealed class {vname} : {type_name}"));
        w.line("{");
        w.indent();
        match enum_literal(v) {
            Some(lit) => {
                w.line(&format!("public static readonly {vname} Instance = new();"));
                w.line(&format!("public override byte[] ToJson() => JsonSerializer.SerializeToUtf8Bytes<{}>({lit});",
                    cs_typeref(&v.ty, opts)));
            }
            None => {
                let ct = qualified(cs_typeref(&v.ty, opts), &v.ty, ns);
                w.line(&format!("public {ct} Value {{ get; }}"));
                w.line(&format!("public {vname}({ct} value) => Value = value;"));
                w.line(&format!(
                    "public override byte[] ToJson() => {};",
                    cs_json_to_bytes(&v.ty, "Value", opts)
                ));
            }
        }
        w.dedent();
        w.line("}");
        w.blank();
    }

    // Factory methods
    for v in &e.variants {
        let vname = cddlc_codegen::csharp_variant_name(&v.name);
        match enum_literal(v) {
            Some(_) => w.line(&format!(
                "public static {vname} Create{vname}() => {vname}.Instance;"
            )),
            None => w.line(&format!(
                "public static {vname} Create{vname}({} value) => new(value);",
                qualified(cs_typeref(&v.ty, opts), &v.ty, ns)
            )),
        }
    }
    w.blank();

    w.line(&format!(
        "public static {type_name} Default => {};",
        enum_variant_default(e, ns, opts)
    ));
    w.blank();

    w.line("public abstract byte[] ToJson();");
    w.blank();
    emit_choice_equality(w, &type_name, "ToJson", "other.ToJson");

    // FromJson: the first variant, in the CDDL's order, that the value matches.
    w.line(&format!("public static {type_name} FromJson(byte[] data)"));
    w.line("{");
    w.indent();
    w.line("using var doc = JsonDocument.Parse(data);");
    w.line(&format!(
        "return ({type_name})Cddl_.Choice(doc.RootElement,"
    ));
    w.indent();
    let n = e.variants.len();
    for (i, v) in e.variants.iter().enumerate() {
        let vname = cddlc_codegen::csharp_variant_name(&v.name);
        let sep = if i + 1 == n { ");" } else { "," };
        match enum_literal(v) {
            Some(_) if matches!(v.ty, TypeRef::Primitive(Primitive::Null)) => w.line(&format!(
                "j => j.ValueKind == JsonValueKind.Null ? {vname}.Instance : throw new JsonException(\"not {vname}\"){sep}"
            )),
            Some(lit) => w.line(&format!(
                "j => {} == {lit} ? {vname}.Instance : throw new JsonException(\"not {vname}\"){sep}",
                cs_json_from_element(&v.ty, "j", opts)
            )),
            // A named variant isn't JSON null, which System.Text.Json reads as
            // a null object rather than failing (dgtlrift/cddlc#224).
            None if matches!(&v.ty, TypeRef::Named(n) if !NULLABLE_TYPES.with(|t| t.borrow().contains(n.as_str()))) => w.line(&format!(
                "j => j.ValueKind == JsonValueKind.Null ? throw new JsonException(\"null\") : new {vname}({}){sep}",
                qualified(cs_json_from_element(&v.ty, "j", opts), &v.ty, ns)
            )),
            None => w.line(&format!("j => new {vname}({}){sep}", qualified(cs_json_from_element(&v.ty, "j", opts), &v.ty, ns))),
        }
    }
    if n == 0 {
        w.line(");");
    }
    w.dedent();
    w.dedent();
    w.line("}");

    w.dedent();
    w.line("}");
    w.blank();
    emit_delegating_json_converter(w, &type_name);
}

/// JSON bytes for `expr`, a value of type `ty`.
fn cs_json_to_bytes(ty: &TypeRef, expr: &str, opts: &CodegenOptions) -> String {
    match cs_base(ty) {
        TypeRef::Named(_) => format!("{expr}.ToJson()"),
        TypeRef::Primitive(Primitive::Bstr) => {
            format!("JsonSerializer.SerializeToUtf8Bytes(Base64Url.Encode({expr}))")
        }
        TypeRef::Primitive(Primitive::Any) => {
            format!("JsonSerializer.SerializeToUtf8Bytes({expr})")
        }
        _ => format!(
            "JsonSerializer.SerializeToUtf8Bytes<{}>({expr})",
            cs_typeref(ty, opts)
        ),
    }
}

/// An expression reading a value of type `ty` from the JsonElement `el`;
/// throws when the element isn't one.
fn cs_json_from_element(ty: &TypeRef, el: &str, opts: &CodegenOptions) -> String {
    match cs_base(ty) {
        TypeRef::Named(n) => format!(
            "{}.FromJson(System.Text.Encoding.UTF8.GetBytes({el}.GetRawText()))", to_pascal_case(n)
        ),
        TypeRef::Primitive(Primitive::Bstr) => format!("Base64Url.Decode({el}.GetString()!)"),
        // Its own copy, which outlives the document it was read from.
        TypeRef::Primitive(Primitive::Any) => format!("{el}.Clone()"),
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined) =>
            format!("({el}.ValueKind == JsonValueKind.Null ? null : throw new JsonException(\"expected null\"))"),
        TypeRef::Choice(alts) => {
            let e2 = format!("{}1", el.replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
            let tries: Vec<String> = alts.iter()
                .map(|a| format!("{e2} => (object?){}", cs_json_from_element(a, &e2, opts)))
                .collect();
            let call = format!("Cddl_.Choice({el}, {})", tries.join(", "));
            match cs_typeref(ty, opts).as_str() {
                "object" => call,
                t => format!("({t}){call}"),
            }
        }
        _ => format!("{el}.Deserialize<{}>()!", cs_typeref(ty, opts)),
    }
}

/// A choice's `Equals` and `GetHashCode`: equal when the encodings are, as a
/// map's keys compare, so a map keyed by a choice finds its entries
/// (dgtlrift/cddlc#287). Without them, keys compared by reference: a decoded
/// map's keys never equalled the ones it was built with. `mine` and `theirs`
/// give this value's and `other`'s encoding.
fn emit_choice_equality(w: &mut IndentWriter, type_name: &str, mine: &str, theirs: &str) {
    w.line("/// <summary>Equal when the encodings are: the same item, as a map's keys compare.</summary>");
    w.line("public override bool Equals(object? obj) =>");
    w.line(&format!(
        "    ReferenceEquals(this, obj) || obj is {type_name} other && Cddl_.SameEncoding({mine}, {theirs});"
    ));
    w.blank();
    w.line(&format!(
        "public override int GetHashCode() => Cddl_.EncodingHash({mine});"
    ));
    w.blank();
}

/// The JSON counterpart of `emit_cbor_helpers`: trying a choice's alternatives.
fn emit_json_helpers(w: &mut IndentWriter) {
    for l in [
        "internal static class Cddl_",
        "{",
        "    public static object Choice(JsonElement element, params Func<JsonElement, object?>[] alternatives)",
        "    {",
        "        foreach (var alternative in alternatives)",
        "        {",
        "            try { return alternative(element)!; }",
        "            catch (Exception e) when (e is JsonException or InvalidOperationException or FormatException",
        "                                      or OverflowException or JsonValidationException) { }",
        "        }",
        "        throw new JsonException(\"The value is none of the choice's alternatives\");",
        "    }",
        "",
        "    /// <summary>Whether two encodings are the same: a choice's equality, as",
        "    /// a map's keys compare (dgtlrift/cddlc#287). One that fails to encode",
        "    /// equals nothing.</summary>",
        "    public static bool SameEncoding(Func<byte[]> a, Func<byte[]> b)",
        "    {",
        "        var x = TryEncoding(a);",
        "        var y = TryEncoding(b);",
        "        return x is not null && y is not null && x.AsSpan().SequenceEqual(y);",
        "    }",
        "",
        "    /// <summary>A hash of the encoding, to go with <see cref=\"SameEncoding\"/>.</summary>",
        "    public static int EncodingHash(Func<byte[]> encoding)",
        "    {",
        "        var x = TryEncoding(encoding);",
        "        if (x is null) return 0;",
        "        var h = new HashCode();",
        "        h.AddBytes(x);",
        "        return h.ToHashCode();",
        "    }",
        "",
        "    static byte[]? TryEncoding(Func<byte[]> encoding)",
        "    {",
        "        try { return encoding(); }",
        "        catch (Exception) { return null; }",
        "    }",
        "",
        "    /// <summary>Byte strings compared by their bytes, for a dictionary's keys.</summary>",
        "    public static readonly IEqualityComparer<byte[]> Bytes = new BytesComparer();",
        "",
        "    sealed class BytesComparer : IEqualityComparer<byte[]>",
        "    {",
        "        public bool Equals(byte[]? x, byte[]? y) =>",
        "            ReferenceEquals(x, y) || x is not null && y is not null && x.AsSpan().SequenceEqual(y);",
        "",
        "        public int GetHashCode(byte[] obj)",
        "        {",
        "            var h = new HashCode();",
        "            h.AddBytes(obj);",
        "            return h.ToHashCode();",
        "        }",
        "    }",
        "",
        "    /// <summary>A key's text, from its JSON: a string's own text, else the raw JSON (`1`).</summary>",
        "    public static string KeyText(byte[] json)",
        "    {",
        "        using var doc = JsonDocument.Parse(json);",
        "        return doc.RootElement.ValueKind == JsonValueKind.String ? doc.RootElement.GetString()! : doc.RootElement.GetRawText();",
        "    }",
        "    /// <summary>A key's JSON, from its text: an integer's digits stay a number, anything else is a string.</summary>",
        "    public static byte[] KeyJson(string name) =>",
        "        long.TryParse(name, System.Globalization.NumberStyles.AllowLeadingSign, System.Globalization.CultureInfo.InvariantCulture, out _)",
        "            ? System.Text.Encoding.UTF8.GetBytes(name)",
        "            : JsonSerializer.SerializeToUtf8Bytes(name);",
        "    public static byte[] Json(Action<Utf8JsonWriter> write)",
        "    {",
        "        using var stream = new System.IO.MemoryStream();",
        "        using (var writer = new Utf8JsonWriter(stream)) write(writer);",
        "        return stream.ToArray();",
        "    }",
        "",
        "    /// <summary>Writes a value of one of a choice's alternatives.</summary>",
        "    public static void WriteChoice(Utf8JsonWriter writer, object? value, JsonSerializerOptions options)",
        "    {",
        "        if (value is byte[] b) writer.WriteStringValue(Base64Url.Encode(b));",
        "        else if (value is null) writer.WriteNullValue();",
        "        else JsonSerializer.Serialize(writer, value, ConverterType(value.GetType()), options);",
        "    }",
        "",
        "    /// <summary>The type to write a value as: the nearest with a converter, so a choice's",
        "    /// variant (a nested subclass) is written as its choice, not as its properties.</summary>",
        "    static Type ConverterType(Type t)",
        "    {",
        "        for (var b = t; b is not null && b != typeof(object); b = b.BaseType)",
        "            if (b.IsDefined(typeof(JsonConverterAttribute), false)) return b;",
        "        return t;",
        "    }",
        "}",
        "",
        "/// <summary>A byte string is a base64url string in JSON.</summary>",
        "public sealed class Base64UrlJsonConverter : JsonConverter<byte[]>",
        "{",
        "    public override byte[] Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)",
        "        => Base64Url.Decode(reader.GetString() ?? throw new JsonException(\"expected a base64url string\"));",
        "",
        "    public override void Write(Utf8JsonWriter writer, byte[] value, JsonSerializerOptions options)",
        "        => writer.WriteStringValue(Base64Url.Encode(value));",
        "}",
        "",
        "/// <summary>An optional nil member: present (DBNull.Value) when its null is there.</summary>",
        "public sealed class PresentNullJsonConverter : JsonConverter<DBNull?>",
        "{",
        "    public override bool HandleNull => true;",
        "",
        "    public override DBNull? Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)",
        "        => reader.TokenType == JsonTokenType.Null ? DBNull.Value : throw new JsonException(\"expected null\");",
        "",
        "    public override void Write(Utf8JsonWriter writer, DBNull? value, JsonSerializerOptions options)",
        "        => writer.WriteNullValue();",
        "}",
    ] {
        if l.is_empty() { w.blank(); } else { w.line(l); }
    }
    w.blank();
}

/// A JSON converter for a generated type that isn't a plain class (an enum,
/// an alias, an array, a map): it goes through the type's ToJson / FromJson,
/// so the type can be a member of a class.
fn emit_delegating_json_converter(w: &mut IndentWriter, type_name: &str) {
    w.line(&format!(
        "public sealed class {type_name}JsonConverter : JsonConverter<{type_name}>"
    ));
    w.line("{");
    w.indent();
    w.line(&format!("public override {type_name} Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)"));
    w.line("{");
    w.indent();
    w.line("using var doc = JsonDocument.ParseValue(ref reader);");
    w.line(&format!("return {type_name}.FromJson(System.Text.Encoding.UTF8.GetBytes(doc.RootElement.GetRawText()));"));
    w.dedent();
    w.line("}");
    w.blank();
    w.line(&format!("public override void Write(Utf8JsonWriter writer, {type_name} value, JsonSerializerOptions options)"));
    w.indent();
    w.line("=> writer.WriteRawValue(value.ToJson());");
    w.dedent();
    w.dedent();
    w.line("}");
}

/// A statement writing `expr`, a value of type `ty`, to `writer`.
fn cs_json_write_stmt(ty: &TypeRef, expr: &str, opts: &CodegenOptions) -> String {
    match cs_base(ty) {
        TypeRef::Primitive(Primitive::Bstr) => {
            format!("writer.WriteStringValue(Base64Url.Encode({expr}));")
        }
        TypeRef::Primitive(Primitive::Any) => format!("{expr}.WriteTo(writer);"),
        TypeRef::Primitive(Primitive::Null | Primitive::Undefined) => {
            "writer.WriteNullValue();".into()
        }
        TypeRef::Named(_) => format!("writer.WriteRawValue({expr}.ToJson());"),
        _ if cs_typeref(ty, opts) == "object" => {
            format!("Cddl_.WriteChoice(writer, {expr}, options);")
        }
        _ => format!("JsonSerializer.Serialize(writer, {expr}, options);"),
    }
}

/// A per-member converter for a member whose type is a choice of C# types.
fn emit_choice_member_converter(
    w: &mut IndentWriter,
    name: &str,
    ty: &TypeRef,
    opts: &CodegenOptions,
) {
    w.line(&format!(
        "public sealed class {name} : JsonConverter<object>"
    ));
    w.line("{");
    w.indent();
    w.line("public override object Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)");
    w.line("{");
    w.indent();
    w.line("using var doc = JsonDocument.ParseValue(ref reader);");
    w.line(&format!(
        "return {};",
        cs_json_from_element(ty, "doc.RootElement", opts)
    ));
    w.dedent();
    w.line("}");
    w.blank();
    w.line("public override void Write(Utf8JsonWriter writer, object value, JsonSerializerOptions options)");
    w.indent();
    w.line("=> Cddl_.WriteChoice(writer, value, options);");
    w.dedent();
    w.dedent();
    w.line("}");
}

// ── Array ─────────────────────────────────────────────────────────────────────

/// The record an array of a repeated group holds, whose members sit inline
/// in the array (dgtlrift/cddlc#90).
fn flat_record<'m>(a: &ArrayDef, module: &'m IrModule) -> Option<&'m StructDef> {
    match (&a.element, a.flat) {
        (TypeRef::Named(n), true) => match module.get(n) {
            Some(TypeDef::Struct(s)) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// An array of a repeated group (`[* (a: uint, b: tstr)]`): a list of its
/// records, whose members are written inline, one group after another
/// (`[1, "x", 2, "y"]`).
fn emit_flat_array(w: &mut IndentWriter, a: &ArrayDef, rec: &StructDef, opts: &CodegenOptions) {
    emit_doc_comment(w, a.doc.as_deref());
    if a.deprecated {
        w.line("[Obsolete]");
    }

    let type_name = to_pascal_case(&a.name);
    let elem_ty = cs_typeref(&a.element, opts);
    let width = rec.fields.len();

    if opts.is_json() {
        w.line(&format!(
            "[JsonConverter(typeof({type_name}JsonConverter))]"
        ));
    }
    w.line(&format!("public sealed class {type_name}"));
    w.line("{");
    w.indent();
    w.line(&format!("public List<{elem_ty}> Items {{ get; }} = new();"));
    w.blank();
    emit_cs_items_default(w, &type_name, &a.element, &a.occurrence, opts);
    w.blank();

    if opts.is_json() {
        w.line("public byte[] ToJson() => Cddl_.Json(writer =>");
        w.line("{");
        w.indent();
        w.line("var options = JsonSerializerOptions.Default;");
        w.line("writer.WriteStartArray();");
        w.line("foreach (var item in Items)");
        w.line("{");
        w.indent();
        for f in &rec.fields {
            w.line(&cs_json_write_stmt(
                &f.ty,
                &format!("item.{}", to_pascal_case(&f.name)),
                opts,
            ));
        }
        w.dedent();
        w.line("}");
        w.line("writer.WriteEndArray();");
        w.dedent();
        w.line("});");
        w.blank();
        w.line(&format!("public static {type_name} FromJson(byte[] data)"));
        w.line("{");
        w.indent();
        w.line("using var doc = JsonDocument.Parse(data);");
        w.line("var a = doc.RootElement;");
        w.line(&format!(
            "if (a.ValueKind != JsonValueKind.Array || a.GetArrayLength() % {width} != 0) throw new JsonException(\"{type_name}: expected an array of groups of {width}\");"
        ));
        w.line(&format!("var result = new {type_name}();"));
        w.line(&format!(
            "for (int i = 0; i < a.GetArrayLength(); i += {width})"
        ));
        w.line("{");
        w.indent();
        w.line(&format!("result.Items.Add(new {elem_ty}"));
        w.line("{");
        w.indent();
        for (j, f) in rec.fields.iter().enumerate() {
            w.line(&format!(
                "{} = {},",
                to_pascal_case(&f.name),
                cs_json_from_element(&f.ty, &format!("a[i + {j}]"), opts)
            ));
        }
        w.dedent();
        w.line("});");
        w.dedent();
        w.line("}");
        w.line("return result;");
        w.dedent();
        w.line("}");
    } else {
        w.line("public void Encode(CborWriter writer)");
        w.line("{");
        w.indent();
        if let Some(tag) = a.tagged {
            w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
        }
        w.line(&format!("writer.WriteStartArray(Items.Count * {width});"));
        w.line("foreach (var item in Items)");
        w.line("{");
        w.indent();
        for f in &rec.fields {
            emit_cs_encode_value(
                w,
                &f.ty,
                &format!("item.{}", to_pascal_case(&f.name)),
                &Occurrence::Required,
                opts,
            );
        }
        w.dedent();
        w.line("}");
        w.line("writer.WriteEndArray();");
        w.dedent();
        w.line("}");
        w.blank();

        // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).

        w.line(&format!(

            "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"

        ));

        w.blank();

        w.line(&format!(
            "public static {type_name} Decode(CborReader reader)"
        ));
        w.line("{");
        w.indent();
        if let Some(tag) = a.tagged {
            w.line("var tag = reader.ReadTag();");
            w.line(&format!(
                "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
                tag.0
            ));
        }
        w.line(&format!("var result = new {type_name}();"));
        w.line("var length = reader.ReadStartArray();");
        w.line(&format!(
            "if (length is int n && n % {width} != 0) throw Cddl_.Fail(\"whole groups of {width} items ({type_name})\");"
        ));
        w.line("var count  = length ?? int.MaxValue;");
        w.line(&format!("for (int i = 0; i < count; i += {width})"));
        w.line("{");
        w.indent();
        w.line("if (length == null && reader.PeekState() == CborReaderState.EndArray) break;");
        for f in &rec.fields {
            let ty = cs_field_type(&f.ty, &Occurrence::Required, opts);
            let local = format!("m_{}", to_snake_case(&f.name));
            let def = cs_default_value(&f.ty, &Occurrence::Required, opts);
            w.line(&format!("{ty} {local} = {def};"));
            cs_enter(
                w,
                &format!(
                    "$\"[{{i + {j}}}]\"",
                    j = rec
                        .fields
                        .iter()
                        .position(|g| std::ptr::eq(g, f))
                        .unwrap_or(0)
                ),
                &f.ty,
            );
            emit_cs_decode_field(
                w,
                &f.ty,
                &local,
                &f.constraints,
                &f.name,
                &Occurrence::Required,
                opts,
            );
            cs_leave(w);
        }
        w.line(&format!("result.Items.Add(new {elem_ty}"));
        w.line("{");
        w.indent();
        for f in &rec.fields {
            w.line(&format!(
                "{} = m_{},",
                to_pascal_case(&f.name),
                to_snake_case(&f.name)
            ));
        }
        w.dedent();
        w.line("});");
        w.dedent();
        w.line("}");
        w.line("reader.ReadEndArray();");
        w.line("return result;");
        w.dedent();
        w.line("}");
    }

    w.dedent();
    w.line("}");
    if opts.is_json() {
        w.blank();
        emit_delegating_json_converter(w, &type_name);
    }
}

/// A class's `Default`: `new()`, with the fewest items each repeated member
/// needs (`+locator-option` in RFC 8990's `response-message`), each its item
/// type's `Default`, so a value nesting it is valid too (dgtlrift/cddlc#438).
fn emit_cs_struct_default(
    w: &mut IndentWriter,
    s: &StructDef,
    type_name: &str,
    ns: &str,
    opts: &CodegenOptions,
) {
    let fills: Vec<String> = s
        .fields
        .iter()
        .filter(|f| !matches!(f.occurrence, Occurrence::Required | Occurrence::Optional))
        .filter(|f| !cddlc_codegen::may_be_empty(&f.occurrence))
        .map(|f| {
            format!(
                "for (var i = 0; i < {}; i++) v.{}.Add({});",
                cddlc_codegen::fill_count(&f.occurrence, 0),
                to_pascal_case(&f.name),
                // Qualified: a member can share its item type's name and
                // hide it (`LocatorOption` holds `LocatorOption`s).
                qualified(cs_type_default(&f.ty, opts), &f.ty, ns)
            )
        })
        .collect();
    if fills.is_empty() {
        w.line(&format!("public static {type_name} Default => new();"));
    } else {
        w.line(&format!(
            "public static {type_name} Default {{ get {{ var v = new {type_name}(); {} return v; }} }}",
            fills.join(" ")
        ));
    }
}

/// An array's `Default`: empty, or with the fewest items it needs, each its
/// item type's `Default` (`[+ int]`; dgtlrift/cddlc#505).
fn emit_cs_items_default(
    w: &mut IndentWriter,
    type_name: &str,
    element: &TypeRef,
    occ: &Occurrence,
    opts: &CodegenOptions,
) {
    if cddlc_codegen::may_be_empty(occ) {
        w.line(&format!("public static {type_name} Default => new();"));
        return;
    }
    let min = cddlc_codegen::fill_count(occ, 0);
    w.line(&format!(
        "public static {type_name} Default {{ get {{ var v = new {type_name}(); for (var i = 0; i < {min}; i++) v.Items.Add({}); return v; }} }}",
        cs_type_default(element, opts)
    ));
}

fn emit_array(w: &mut IndentWriter, a: &ArrayDef, opts: &CodegenOptions) {
    emit_doc_comment(w, a.doc.as_deref());
    if a.deprecated {
        w.line("[Obsolete]");
    }

    let type_name = to_pascal_case(&a.name);
    let elem_ty = cs_typeref(&a.element, opts);

    if opts.is_json() {
        w.line(&format!(
            "[JsonConverter(typeof({type_name}JsonConverter))]"
        ));
    }
    w.line(&format!("public sealed class {type_name}"));
    w.line("{");
    w.indent();

    w.line(&format!("public List<{elem_ty}> Items {{ get; }} = new();"));
    w.blank();
    emit_cs_items_default(w, &type_name, &a.element, &a.occurrence, opts);
    w.blank();

    if opts.is_json() {
        w.line("public byte[] ToJson() => Cddl_.Json(writer =>");
        w.line("{");
        w.indent();
        w.line("var options = JsonSerializerOptions.Default;");
        w.line("writer.WriteStartArray();");
        w.line(&format!(
            "foreach (var item in Items) {}",
            cs_json_write_stmt(&a.element, "item", opts)
        ));
        w.line("writer.WriteEndArray();");
        w.dedent();
        w.line("});");
        w.blank();
        w.line(&format!("public static {type_name} FromJson(byte[] data)"));
        w.line("{");
        w.indent();
        w.line("using var doc = JsonDocument.Parse(data);");
        w.line(&format!("if (doc.RootElement.ValueKind != JsonValueKind.Array) throw new JsonException(\"{type_name}: expected an array\");"));
        w.line(&format!("var result = new {type_name}();"));
        w.line(&format!(
            "foreach (var item in doc.RootElement.EnumerateArray()) result.Items.Add({});",
            cs_json_from_element(&a.element, "item", opts)
        ));
        emit_cs_count_check(
            w,
            &a.occurrence,
            "result.Items.Count",
            &type_name,
            "items",
            true,
        );
        w.line("return result;");
        w.dedent();
        w.line("}");
    } else {
        // Encode
        w.line("public void Encode(CborWriter writer)");
        w.line("{");
        w.indent();
        if let Some(tag) = a.tagged {
            w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
        }
        w.line("writer.WriteStartArray(Items.Count);");
        w.line("foreach (var item in Items)");
        w.line("{");
        w.indent();
        emit_cs_encode_value(w, &a.element, "item", &Occurrence::Required, opts);
        w.dedent();
        w.line("}");
        w.line("writer.WriteEndArray();");
        w.dedent();
        w.line("}");
        w.blank();

        // Decode
        // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).
        w.line(&format!(
            "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"
        ));
        w.blank();
        w.line(&format!(
            "public static {type_name} Decode(CborReader reader)"
        ));
        w.line("{");
        w.indent();
        if let Some(tag) = a.tagged {
            w.line("var tag = reader.ReadTag();");
            w.line(&format!(
                "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
                tag.0
            ));
        }
        w.line(&format!("var result = new {type_name}();"));
        w.line("var length = reader.ReadStartArray();");
        w.line("var count  = length ?? int.MaxValue;");
        w.line("for (int i = 0; i < count; i++)");
        w.line("{");
        w.indent();
        w.line("if (length == null && reader.PeekState() == CborReaderState.EndArray) break;");
        let decode_expr = cs_decode_expr(&a.element, opts);
        cs_enter(w, "$\"[{i}]\"", &a.element);
        w.line(&format!("result.Items.Add({decode_expr});"));
        cs_leave(w);
        w.dedent();
        w.line("}");
        emit_cs_count_check(
            w,
            &a.occurrence,
            "result.Items.Count",
            &type_name,
            "items",
            false,
        );
        w.line("reader.ReadEndArray();");
        w.line("return result;");
        w.dedent();
        w.line("}");
    }

    w.dedent();
    w.line("}");
    if opts.is_json() {
        w.blank();
        emit_delegating_json_converter(w, &type_name);
    }
}

// ── Map ───────────────────────────────────────────────────────────────────────

/// A table (`{ * tstr => uint }`): a class holding a `Dictionary` (dgtlrift/cddlc#82).
fn emit_map(w: &mut IndentWriter, m: &MapDef, opts: &CodegenOptions) {
    emit_doc_comment(w, m.doc.as_deref());
    if m.deprecated {
        w.line("[Obsolete]");
    }

    let type_name = to_pascal_case(&m.name);
    let key_ty = cs_typeref(&m.key_ty, opts);
    let val_ty = cs_typeref(&m.val_ty, opts);

    if opts.is_json() {
        w.line(&format!(
            "[JsonConverter(typeof({type_name}JsonConverter))]"
        ));
    }
    w.line(&format!("public sealed class {type_name}"));
    w.line("{");
    w.indent();

    w.line(&format!(
        "public Dictionary<{key_ty}, {val_ty}> Entries {{ get; }} = {};",
        cs_new_dictionary(&key_ty)
    ));
    w.blank();
    // With the entry it needs (`{ + tstr => tstr }`; dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&m.occurrence) {
        w.line(&format!("public static {type_name} Default => new();"));
    } else {
        w.line(&format!(
            "public static {type_name} Default {{ get {{ var v = new {type_name}(); v.Entries.Add({}, {}); return v; }} }}",
            cs_type_default(&m.key_ty, opts),
            cs_type_default(&m.val_ty, opts)
        ));
    }
    w.blank();

    if opts.is_json() {
        // JSON object member names are strings; other keys are written as text.
        let (key_out, key_in) = if key_ty == "string" {
            ("kv.Key".to_owned(), "p.Name".to_owned())
        } else if matches!(m.key_ty, TypeRef::Named(_)) {
            // A named key (`Claim-Label = int / text`, RFC 9597) goes through
            // its own JSON: an int key is its digits.
            (
                "Cddl_.KeyText(kv.Key.ToJson())".to_owned(),
                format!("{key_ty}.FromJson(Cddl_.KeyJson(p.Name))"),
            )
        } else {
            (
                "System.Convert.ToString(kv.Key, System.Globalization.CultureInfo.InvariantCulture)!".to_owned(),
                format!("{key_ty}.Parse(p.Name, System.Globalization.CultureInfo.InvariantCulture)"),
            )
        };
        w.line("public byte[] ToJson() => Cddl_.Json(writer =>");
        w.line("{");
        w.indent();
        w.line("var options = JsonSerializerOptions.Default;");
        w.line("writer.WriteStartObject();");
        w.line("foreach (var kv in Entries)");
        w.line("{");
        w.indent();
        w.line(&format!("writer.WritePropertyName({key_out});"));
        w.line(&cs_json_write_stmt(&m.val_ty, "kv.Value", opts));
        w.dedent();
        w.line("}");
        w.line("writer.WriteEndObject();");
        w.dedent();
        w.line("});");
        w.blank();
        w.line(&format!("public static {type_name} FromJson(byte[] data)"));
        w.line("{");
        w.indent();
        w.line("using var doc = JsonDocument.Parse(data);");
        w.line(&format!("if (doc.RootElement.ValueKind != JsonValueKind.Object) throw new JsonException(\"{type_name}: expected an object\");"));
        w.line(&format!("var result = new {type_name}();"));
        w.line("foreach (var p in doc.RootElement.EnumerateObject())");
        w.line(&format!(
            "    if (!result.Entries.TryAdd({key_in}, {})) throw new JsonException(\"Duplicate map key\");",
            cs_json_from_element(&m.val_ty, "p.Value", opts)
        ));
        emit_cs_count_check(
            w,
            &m.occurrence,
            "result.Entries.Count",
            &type_name,
            "entries",
            true,
        );
        w.line("return result;");
        w.dedent();
        w.line("}");
    } else {
        emit_cs_encode_head(w, opts.dcbor);
        w.line("{");
        w.indent();
        if let Some(tag) = m.tagged {
            w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
        }
        w.line("writer.WriteStartMap(Entries.Count);");
        w.line("foreach (var kv in Entries)");
        w.line("{");
        w.indent();
        emit_cs_encode_value(w, &m.key_ty, "kv.Key", &Occurrence::Required, opts);
        emit_cs_encode_value(w, &m.val_ty, "kv.Value", &Occurrence::Required, opts);
        w.dedent();
        w.line("}");
        w.line("writer.WriteEndMap();");
        w.dedent();
        w.line("}");
        w.blank();

        // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).

        w.line(&format!(

            "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"

        ));

        w.blank();

        w.line(&format!(
            "public static {type_name} Decode(CborReader reader)"
        ));
        w.line("{");
        w.indent();
        if let Some(tag) = m.tagged {
            w.line("var tag = reader.ReadTag();");
            w.line(&format!(
                "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
                tag.0
            ));
        }
        w.line(&format!("var result = new {type_name}();"));
        w.line("reader.ReadStartMap();");
        w.line("while (reader.PeekState() != CborReaderState.EndMap)");
        w.line("{");
        w.indent();
        w.line(&format!("var key = {};", cs_decode_expr(&m.key_ty, opts)));
        cs_enter(w, "Cddl_.Seg(key!)", &m.val_ty);
        w.line(&format!("var value = {};", cs_decode_expr(&m.val_ty, opts)));
        w.line("if (!result.Entries.TryAdd(key, value)) throw Cddl_.Fail(\"no duplicate keys\");");
        cs_leave(w);
        w.dedent();
        w.line("}");
        emit_cs_count_check(
            w,
            &m.occurrence,
            "result.Entries.Count",
            &type_name,
            "entries",
            false,
        );
        w.line("reader.ReadEndMap();");
        w.line("return result;");
        w.dedent();
        w.line("}");
    }

    w.dedent();
    w.line("}");
    if opts.is_json() {
        w.blank();
        emit_delegating_json_converter(w, &type_name);
    }
}

/// Throws unless `n` items or entries of an array or a map are within
/// `occ`'s bounds (`{ + tstr => tstr }`, dgtlrift/cddlc#505).
fn emit_cs_count_check(
    w: &mut IndentWriter,
    occ: &cddlc_ir::Occurrence,
    n: &str,
    type_name: &str,
    of: &str,
    json: bool,
) {
    let (min, max) = cddlc_codegen::repeat_bounds(occ);
    let mut conds = Vec::new();
    if min > 0 {
        conds.push((format!("{n} < {min}"), format!("at least {min} {of}")));
    }
    if let Some(max) = max {
        conds.push((format!("{n} > {max}"), format!("at most {max} {of}")));
    }
    for (cond, msg) in conds {
        if json {
            w.line(&format!(
                "if ({cond}) throw new JsonException({});",
                q_lit(&format!("{type_name}: {msg}"))
            ));
        } else {
            w.line(&format!("if ({cond}) throw Cddl_.Fail({});", q_lit(&msg)));
        }
    }
}

// ── Alias ─────────────────────────────────────────────────────────────────────

fn emit_alias(w: &mut IndentWriter, a: &AliasDef, opts: &CodegenOptions) {
    emit_doc_comment(w, a.doc.as_deref());
    if a.deprecated {
        w.line("[Obsolete]");
    }

    let type_name = to_pascal_case(&a.name);
    let inner = cs_typeref(&a.ty, opts);
    let exc_name = if opts.is_json() {
        "JsonValidationException"
    } else {
        "CborValidationException"
    };

    if opts.is_json() {
        w.line(&format!(
            "[JsonConverter(typeof({type_name}JsonConverter))]"
        ));
    }
    if a.constraints.is_empty() && a.tagged.is_none() {
        w.line(&format!("public sealed class {type_name}"));
        w.line("{");
        w.indent();
        w.line(&format!(
            "public {inner} Value {{ get; set; }} = {};",
            cs_type_default(&a.ty, opts)
        ));
        w.blank();
        w.line(&format!("public static {type_name} Default => new();"));
        w.blank();
        if opts.is_json() {
            w.line(&format!(
                "public byte[] ToJson() => {};",
                cs_json_to_bytes(&a.ty, "Value", opts)
            ));
            w.blank();
            w.line(&format!("public static {type_name} FromJson(byte[] data)"));
            w.line("{");
            w.indent();
            w.line("using var doc = JsonDocument.Parse(data);");
            w.line(&format!(
                "return new {type_name} {{ Value = {} }};",
                cs_json_from_element(&a.ty, "doc.RootElement", opts)
            ));
            w.dedent();
            w.line("}");
        } else {
            w.line("public void Encode(CborWriter writer)");
            w.line("{");
            w.indent();
            emit_cs_encode_value(w, &a.ty, "this.Value", &Occurrence::Required, opts);
            w.dedent();
            w.line("}");
            w.blank();
            // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).
            w.line(&format!(
                "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"
            ));
            w.blank();
            w.line(&format!(
                "public static {type_name} Decode(CborReader reader)"
            ));
            w.line("{");
            w.indent();
            let decode_expr = cs_decode_expr(&a.ty, opts);
            w.line(&format!(
                "return new {type_name} {{ Value = {decode_expr} }};"
            ));
            w.dedent();
            w.line("}");
        }
        w.dedent();
        w.line("}");
        if opts.is_json() {
            w.blank();
            emit_delegating_json_converter(w, &type_name);
        }
        return;
    }

    // Constrained or tagged alias
    w.line(&format!("public sealed class {type_name}"));
    w.line("{");
    w.indent();

    w.line(&format!("private readonly {inner} _value;"));
    w.blank();
    w.line(&format!("public {inner} Value => _value;"));
    w.blank();
    w.line(&format!(
        "public static {type_name} Default => new({});",
        cs_valid_constrained_value(&a.constraints, &a.ty, opts)
    ));
    w.blank();

    // Constructor with validation
    w.line(&format!("public {type_name}({inner} value)"));
    w.line("{");
    w.indent();
    for c in &a.constraints {
        if let Some(check) = cs_constraint_check(c, "value", &a.ty) {
            let msg = constraint_description(c);
            w.line(&format!("if (!({check}))"));
            w.indent();
            w.line(&format!(
                "throw new {exc_name}(nameof({type_name}), {msg_lit});",
                msg_lit = q_lit(&msg)
            ));
            w.dedent();
        }
    }
    w.line("_value = value;");
    w.dedent();
    w.line("}");
    w.blank();

    if opts.is_json() {
        w.line(&format!(
            "public byte[] ToJson() => {};",
            cs_json_to_bytes(&a.ty, "_value", opts)
        ));
        w.blank();
        w.line(&format!("public static {type_name} FromJson(byte[] data)"));
        w.line("{");
        w.indent();
        w.line("using var doc = JsonDocument.Parse(data);");
        w.line(&format!(
            "return new {type_name}({});",
            cs_json_from_element(&a.ty, "doc.RootElement", opts)
        ));
        w.dedent();
        w.line("}");
    } else {
        w.line("public void Encode(CborWriter writer)");
        w.line("{");
        w.indent();
        if let Some(tag) = a.tagged {
            w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
        }
        emit_cs_encode_value(w, &a.ty, "this._value", &Occurrence::Required, opts);
        w.dedent();
        w.line("}");
        w.blank();

        // Decodes all of `data`; an error says where and why (dgtlrift/cddlc#164).

        w.line(&format!(

            "public static {type_name} FromCbor(byte[] data) => Cddl_.Decode(data, \"{type_name}\", Decode);"

        ));

        w.blank();

        w.line(&format!(
            "public static {type_name} Decode(CborReader reader)"
        ));
        w.line("{");
        w.indent();
        if let Some(tag) = a.tagged {
            w.line("var tag = reader.ReadTag();");
            w.line(&format!(
                "if ((ulong)tag != {0}) throw Cddl_.Fail(\"tag {0}\");",
                tag.0
            ));
        }
        let decode_expr = cs_decode_expr(&a.ty, opts);
        w.line(&format!("var raw = {decode_expr};"));
        w.line(&format!("return new {type_name}(raw);"));
        w.dedent();
        w.line("}");
    }

    w.dedent();
    w.line("}");
    if opts.is_json() {
        w.blank();
        emit_delegating_json_converter(w, &type_name);
    }
}

// ── Encode helpers ────────────────────────────────────────────────────────────

/// Is this C# type a value type (so `T?` is `Nullable<T>`, read through `.Value`)?
fn cs_is_value_type(ty: &TypeRef, opts: &CodegenOptions) -> bool {
    matches!(
        cs_typeref(ty, opts).as_str(),
        "bool" | "ulong" | "long" | "float" | "double"
    )
}

/// The expression for a present optional member's value.
///
/// JSON's `any` is a `JsonElement`, a struct too: a missing one is a
/// `JsonElement?` (RFC 8990's `[M_INVALID, session-id, ?any]`,
/// dgtlrift/cddlc#438).
fn cs_present_expr(ty: &TypeRef, expr: &str, opts: &CodegenOptions) -> String {
    if cs_is_value_type(ty, opts) || cs_typeref(ty, opts) == "JsonElement" {
        format!("{expr}.Value")
    } else {
        expr.to_owned()
    }
}

fn emit_cs_encode_value(
    w: &mut IndentWriter,
    ty: &TypeRef,
    expr: &str,
    occ: &Occurrence,
    opts: &CodegenOptions,
) {
    match occ {
        Occurrence::Optional => {
            w.line(&format!("if ({expr} is not null)"));
            w.line("{");
            w.indent();
            emit_cs_encode_typeref(w, ty, &cs_present_expr(ty, expr, opts), opts);
            w.dedent();
            w.line("} else { writer.WriteNull(); }");
        }
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            w.line(&format!("writer.WriteStartArray({expr}.Count);"));
            w.line(&format!("foreach (var item in {expr})"));
            w.line("{");
            w.indent();
            emit_cs_encode_typeref(w, ty, "item", opts);
            w.dedent();
            w.line("}");
            w.line("writer.WriteEndArray();");
        }
        Occurrence::Required => {
            emit_cs_encode_typeref(w, ty, expr, opts);
        }
    }
}

fn emit_cs_encode_typeref(w: &mut IndentWriter, ty: &TypeRef, expr: &str, opts: &CodegenOptions) {
    match ty {
        TypeRef::Primitive(p) => {
            let call = cs_encode_call(p, expr, opts);
            w.line(&format!("{call};"));
        }
        TypeRef::Named(_) => {
            w.line(&format!("{expr}.Encode(writer);"));
        }
        TypeRef::Tagged(tag, inner) => {
            w.line(&format!("writer.WriteTag((CborTag){});", tag.0));
            emit_cs_encode_typeref(w, inner, expr, opts);
        }
        TypeRef::Choice(alts) => {
            if cs_typeref(ty, opts) != "object" {
                // Every alternative is the same C# type: write it as the first.
                if let Some(first) = alts.first() {
                    emit_cs_encode_typeref(w, first, expr, opts);
                }
                return;
            }
            // Write the alternative the value holds.
            // Named after the expression, so a nested switch gets its own.
            let var: String = format!(
                "alt_{}",
                expr.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
            );
            let mut seen = Vec::new();
            // A nested choice's alternatives are this one's (`number /
            // script.SpecialNumber`, WebDriver BiDi): its `case object`
            // would take every value, leaving the rest unreachable.
            fn flatten<'a>(cs: &'a [TypeRef], out: &mut Vec<&'a TypeRef>) {
                for c in cs {
                    match c {
                        TypeRef::Choice(inner) => flatten(inner, out),
                        other => out.push(other),
                    }
                }
            }
            let mut flat = Vec::new();
            flatten(alts, &mut flat);
            w.line(&format!("switch ({expr})"));
            w.line("{");
            w.indent();
            for alt in flat {
                let alt_ty = cs_typeref(alt, opts);
                if seen.contains(&alt_ty) {
                    continue;
                }
                seen.push(alt_ty.clone());
                if matches!(cs_base(alt), TypeRef::Primitive(Primitive::Null)) {
                    w.line("case null:");
                } else {
                    w.line(&format!("case {alt_ty} {var}:"));
                }
                w.indent();
                emit_cs_encode_typeref(w, alt, &var, opts);
                w.line("break;");
                w.dedent();
            }
            w.line("default:");
            w.indent();
            w.line(&format!(
                "throw new InvalidOperationException($\"{{{expr}?.GetType()}} isn't one of the choice's alternatives\");"
            ));
            w.dedent();
            w.dedent();
            w.line("}");
        }
    }
}

/// A type with its tags taken off.
/// An optional nil member (`? gone: nil`) is absent or present with the
/// value null (dgtlrift/cddlc#266): a `DBNull?`, null when absent and
/// `DBNull.Value` when present, as `null` means absent for every optional
/// member.
fn cs_optional_nil(ty: &TypeRef, occ: &Occurrence) -> bool {
    matches!(occ, Occurrence::Optional)
        && matches!(cs_base(ty), TypeRef::Primitive(Primitive::Null))
}

fn cs_base(ty: &TypeRef) -> &TypeRef {
    match ty {
        TypeRef::Tagged(_, inner) => cs_base(inner),
        _ => ty,
    }
}

/// Floats are written at their CDDL width (`float32` as four bytes), as the
/// other backends write them, in dCBOR too: a `float64` member takes no
/// shorter float (dgtlrift/cddlc#506). CborWriter alone writes the shortest.
fn cs_encode_call(p: &Primitive, expr: &str, _opts: &CodegenOptions) -> String {
    match p {
        Primitive::Float32 => format!("Cddl_.WriteFloat32(writer, {expr})"),
        Primitive::Float64 | Primitive::Float => {
            format!("Cddl_.WriteFloat64(writer, {expr})")
        }
        Primitive::Bool => format!("writer.WriteBoolean({expr})"),
        Primitive::Null => "writer.WriteNull()".into(),
        Primitive::Undefined => "writer.WriteSimpleValue(CborSimpleValue.Undefined)".into(),
        Primitive::Uint => format!("writer.WriteUInt64({expr})"),
        Primitive::Int => format!("writer.WriteInt64({expr})"),
        Primitive::Float16 => format!("writer.WriteHalf((Half){expr})"),
        Primitive::Tstr => format!("writer.WriteTextString({expr})"),
        Primitive::Bstr => format!("writer.WriteByteString({expr})"),
        // The encoded item, written back unchanged (dgtlrift/cddlc#178).
        Primitive::Any => format!("writer.WriteEncodedValue({expr})"),
    }
}

/// The error a generated `FromCbor` throws (dgtlrift/cddlc#164).
const CS_DECODE_ERROR: &str = r#"/// <summary>
/// Why a value didn't decode (dgtlrift/cddlc#164): where (<see cref="Path"/> from
/// the root, <c>$.steps[1].ok</c>; <see cref="Offset"/>, the item's byte offset),
/// the item <see cref="Found"/> there (diagnostic notation) and what was
/// <see cref="Expected"/>. <see cref="Constraint"/>: the item was the right type,
/// but broke a control (<c>.le</c>, <c>.size</c>, ...). <see cref="Attempts"/>:
/// for a choice, why each alternative didn't decode.
/// </summary>
public sealed class CborDecodeException : CborContentException
{
    public string Path { get; }
    public string Expected { get; }
    public string? Found { get; internal set; }
    public int? Offset { get; internal set; }
    public bool Constraint { get; }
    public IReadOnlyList<string> Attempts { get; }
    internal IReadOnlyList<string> Steps { get; }

    internal CborDecodeException(IReadOnlyList<string> steps, string expected, bool constraint = false,
                                 IReadOnlyList<string>? attempts = null, Exception? inner = null)
        : base(expected, inner)
    {
        Steps = steps;
        Path = "$" + string.Concat(steps);
        Expected = expected;
        Constraint = constraint;
        Attempts = attempts ?? Array.Empty<string>();
    }

    public override string Message =>
        $"{Path}: {(Constraint ? Expected : "expected " + Expected)}{(Found is null ? "" : ", found " + Found)}";
}
"#;

/// Helpers the generated CBOR code calls: reading a null or undefined as a
/// value, a tagged value, and an inline choice (each alternative is tried on
/// the encoded item in turn).
fn emit_cbor_helpers(w: &mut IndentWriter, matched: bool) {
    let lines = [
        "internal static class Cddl_",
        "{",
        "    public static object? ReadNull(CborReader reader) { reader.ReadNull(); return null; }",
        "",
        "    /// <summary>A value's CBOR, from its Encode.</summary>",
        "    public static byte[] Encoded(Action<CborWriter> encode)",
        "    {",
        "        var w = new CborWriter(CborConformanceMode.Lax);",
        "        encode(w);",
        "        return w.Encode();",
        "    }",
        "",
        "    /// <summary>dCBOR (dgtlrift/cddlc#506): the item with every map's entries",
        "    /// in the order of their encoded keys (RFC 8949 §4.2.1).</summary>",
        "    public static byte[] DcborSorted(byte[] b) => DcborItem(b, 0, out _);",
        "",
        "    static byte[] DcborItem(byte[] b, int i, out int end)",
        "    {",
        "        int mt = b[i] >> 5, ai = b[i] & 31, j = i + 1;",
        "        bool indef = ai == 31;",
        "        ulong v = (ulong)ai;",
        "        if (ai >= 24 && ai <= 27)",
        "        {",
        "            int n = 1 << (ai - 24);",
        "            v = 0;",
        "            for (int x = 0; x < n; x++) v = (v << 8) | b[j + x];",
        "            j += n;",
        "        }",
        "        if (mt == 2 || mt == 3)",
        "        {",
        "            int k = j;",
        "            if (indef)",
        "            {",
        "                while (b[k] != 0xff) { DcborItem(b, k, out int next); k = next; }",
        "                k++;",
        "            }",
        "            else",
        "            {",
        "                k = j + (int)v;",
        "            }",
        "            end = k;",
        "            return b[i..k];",
        "        }",
        "        if (mt == 4 || mt == 5)",
        "        {",
        "            var parts = new List<byte[]>();",
        "            int k = j;",
        "            while (indef ? b[k] != 0xff : (ulong)parts.Count < v * (ulong)(mt - 3))",
        "            {",
        "                parts.Add(DcborItem(b, k, out int next));",
        "                k = next;",
        "            }",
        "            if (mt == 5)",
        "            {",
        "                var es = new List<(byte[] Key, byte[] Value)>();",
        "                for (int x = 0; x < parts.Count; x += 2) es.Add((parts[x], parts[x + 1]));",
        "                es.Sort((x, y) => x.Key.AsSpan().SequenceCompareTo(y.Key));",
        "                parts.Clear();",
        "                foreach (var e in es) { parts.Add(e.Key); parts.Add(e.Value); }",
        "            }",
        "            if (indef) { parts.Add(new byte[] { 0xff }); k++; }",
        "            parts.Insert(0, b[i..j]);",
        "            end = k;",
        "            return Concat(parts);",
        "        }",
        "        if (mt == 6)",
        "        {",
        "            var inner = DcborItem(b, j, out end);",
        "            return Concat(new List<byte[]> { b[i..j], inner });",
        "        }",
        "        end = j;",
        "        return b[i..j];",
        "    }",
        "",
        "    static byte[] Concat(List<byte[]> parts)",
        "    {",
        "        int len = 0;",
        "        foreach (var p in parts) len += p.Length;",
        "        var o = new byte[len];",
        "        int off = 0;",
        "        foreach (var p in parts) { p.CopyTo(o, off); off += p.Length; }",
        "        return o;",
        "    }",
        "",
        "    /// <summary>Whether two encodings are the same: a choice's equality, as",
        "    /// a map's keys compare (dgtlrift/cddlc#287). One that fails to encode",
        "    /// equals nothing.</summary>",
        "    public static bool SameEncoding(Func<byte[]> a, Func<byte[]> b)",
        "    {",
        "        var x = TryEncoding(a);",
        "        var y = TryEncoding(b);",
        "        return x is not null && y is not null && x.AsSpan().SequenceEqual(y);",
        "    }",
        "",
        "    /// <summary>A hash of the encoding, to go with <see cref=\"SameEncoding\"/>.</summary>",
        "    public static int EncodingHash(Func<byte[]> encoding)",
        "    {",
        "        var x = TryEncoding(encoding);",
        "        if (x is null) return 0;",
        "        var h = new HashCode();",
        "        h.AddBytes(x);",
        "        return h.ToHashCode();",
        "    }",
        "",
        "    static byte[]? TryEncoding(Func<byte[]> encoding)",
        "    {",
        "        try { return encoding(); }",
        "        catch (Exception) { return null; }",
        "    }",
        "",
        "    /// <summary>Byte strings compared by their bytes, for a dictionary's keys.</summary>",
        "    public static readonly IEqualityComparer<byte[]> Bytes = new BytesComparer();",
        "",
        "    sealed class BytesComparer : IEqualityComparer<byte[]>",
        "    {",
        "        public bool Equals(byte[]? x, byte[]? y) =>",
        "            ReferenceEquals(x, y) || x is not null && y is not null && x.AsSpan().SequenceEqual(y);",
        "",
        "        public int GetHashCode(byte[] obj)",
        "        {",
        "            var h = new HashCode();",
        "            h.AddBytes(obj);",
        "            return h.ToHashCode();",
        "        }",
        "    }",
        "",
        "    public static void WriteFloat32(CborWriter writer, float value)",
        "    {",
        "        var b = new byte[5];",
        "        b[0] = 0xfa;",
        "        System.Buffers.Binary.BinaryPrimitives.WriteSingleBigEndian(b.AsSpan(1), value);",
        "        writer.WriteEncodedValue(b);",
        "    }",
        "",
        "    public static void WriteFloat64(CborWriter writer, double value)",
        "    {",
        "        var b = new byte[9];",
        "        b[0] = 0xfb;",
        "        System.Buffers.Binary.BinaryPrimitives.WriteDoubleBigEndian(b.AsSpan(1), value);",
        "        writer.WriteEncodedValue(b);",
        "    }",
        "",
        "    public static object? ReadUndefined(CborReader reader)",
        "    {",
        "        if (reader.ReadSimpleValue() != CborSimpleValue.Undefined) throw new CborContentException(\"Expected undefined\");",
        "        return null;",
        "    }",
        "",
        "    public static T Tagged<T>(CborReader reader, ulong tag, Func<CborReader, T> read)",
        "    {",
        "        var t = (ulong)reader.ReadTag();",
        "        // A wrong tag is a decode error here, not malformed CBOR (dgtlrift/cddlc#318).",
        "        if (t != tag) throw Fail($\"tag {tag}\");",
        "        return read(reader);",
        "    }",
        "",
        "    /// <summary>The first alternative the item decodes as; <paramref name=\"choice\"/>: the",
        "    /// alternatives as CDDL writes them (<c>circle / result</c>), for the error.</summary>",
        "    public static object Choice(CborReader reader, string choice, params Func<CborReader, object?>[] alternatives)",
        "    {",
        "        var encoded = reader.ReadEncodedValue();",
        "        var names = choice.Split(\" / \");",
        "        var depth = Steps.Count;",
        "        var attempts = new List<string>();",
        "        for (int i = 0; i < alternatives.Length; i++)",
        "        {",
        "            var name = i < names.Length ? names[i] : $\"#{i}\";",
        "            try",
        "            {",
        "                var r = new CborReader(encoded);",
        "                var value = alternative(alternatives[i], r);",
        "                if (r.BytesRemaining == 0) return value!;",
        "                attempts.Add($\"{name}: bytes left over\");",
        "            }",
        "            catch (Exception e) when (IsDecodeError(e))",
        "            {",
        "                // Found: located in the item, from the choice's own depth.",
        "                var x = Explain(e, name);",
        "                if (x.Found is null && Locate(encoded, x.Steps.Skip(depth).ToList()) is int at)",
        "                    x.Found = Diag(encoded, at, x.Expected);",
        "                attempts.Add($\"{name}: {x.Message}\");",
        "            }",
        "            Steps.RemoveRange(depth, Steps.Count - depth);",
        "            Expects.RemoveRange(depth, Expects.Count - depth);",
        "        }",
        "        throw new CborDecodeException(Steps.ToArray(), \"one of \" + choice, false, attempts);",
        "    }",
        "",
        "    static object? alternative(Func<CborReader, object?> f, CborReader r) => f(r);",
        "",
        "    // ── Decode errors (dgtlrift/cddlc#164) ──",
        "    // The path to the item being decoded: each member or item adds its step",
        "    // and the type it expects, and removes them when done; an error leaves",
        "    // them, so they say where it happened.",
        "    [ThreadStatic] static List<string>? steps;",
        "    [ThreadStatic] static List<string>? expects;",
        "    static List<string> Steps => steps ??= new();",
        "    static List<string> Expects => expects ??= new();",
        "",
        "    public static void Enter(string step, string expected) { Steps.Add(step); Expects.Add(expected); }",
        "    public static void Leave() { Steps.RemoveAt(Steps.Count - 1); Expects.RemoveAt(Expects.Count - 1); }",
        "",
        "    /// <summary>A map key as a step of a path: <c>.name</c>, <c>[1]</c> or <c>[\"a b\"]</c>.</summary>",
        "    public static string Seg(object key) => key switch",
        "    {",
        "        string s when System.Text.RegularExpressions.Regex.IsMatch(s, @\"\\A[A-Za-z_][A-Za-z0-9_-]*\\z\") => \".\" + s,",
        "        string s => \"[\" + Quote(s) + \"]\",",
        "        _ => $\"[{key}]\",",
        "    };",
        "",
        "    /// <summary>A key as a JSON string: <c>\"</c>, <c>\\</c> and control characters escaped (dgtlrift/cddlc#164).</summary>",
        "    static string Quote(string s)",
        "    {",
        "        var b = new System.Text.StringBuilder(\"\\\"\");",
        "        foreach (var c in s)",
        "        {",
        "            switch (c)",
        "            {",
        "                case '\"': b.Append(\"\\\\\\\"\"); break;",
        "                case '\\\\': b.Append(\"\\\\\\\\\"); break;",
        "                case '\\n': b.Append(\"\\\\n\"); break;",
        "                case '\\r': b.Append(\"\\\\r\"); break;",
        "                case '\\t': b.Append(\"\\\\t\"); break;",
        "                case '\\b': b.Append(\"\\\\b\"); break;",
        "                case '\\f': b.Append(\"\\\\f\"); break;",
        "                default: if (c < 0x20) b.Append($\"\\\\u{(int)c:x4}\"); else b.Append(c); break;",
        "            }",
        "        }",
        "        return b.Append('\"').ToString();",
        "    }",
        "",
        "    /// <summary>An error at the current path (or a step below it).</summary>",
        "    public static CborDecodeException Fail(string expected, string? step = null) =>",
        "        new(step is null ? Steps.ToArray() : Steps.Append(step).ToArray(), expected);",
        "",
        "    /// <summary>An other entry's key, read by <paramref name=\"read\"/>: one of another",
        "    /// type is a member the type doesn't have (<paramref name=\"expected\"/>).</summary>",
        "    public static T OtherKey<T>(Func<T> read, string expected, string step)",
        "    {",
        "        try { return read(); }",
        "        catch (Exception e) when (IsDecodeError(e)) { throw Fail(expected, step); }",
        "    }",
        "",
        "    /// <summary>A key read by <paramref name=\"read\"/>, if it is one of its type: a",
        "    /// trial of one member with computed keys, the path left as it was (dgtlrift/cddlc#136).</summary>",
        "    public static bool TryKey<T>(Func<T> read, out T value)",
        "    {",
        "        var depth = Steps.Count;",
        "        try { value = read(); return true; }",
        "        catch (Exception e) when (IsDecodeError(e) || e is CborDecodeException)",
        "        {",
        "            Steps.RemoveRange(depth, Steps.Count - depth);",
        "            Expects.RemoveRange(depth, Expects.Count - depth);",
        "            value = default!;",
        "            return false;",
        "        }",
        "    }",
        "",
        "    /// <summary>A map key, to match named members' keys and name a step: text, an",
        "    /// integer, or another item as its diagnostic notation (dgtlrift/cddlc#136).</summary>",
        "    public static object KeyOf(CborReader r) => r.PeekState() switch",
        "    {",
        "        CborReaderState.TextString => r.ReadTextString(),",
        "        CborReaderState.UnsignedInteger or CborReaderState.NegativeInteger => r.ReadInt64(),",
        "        _ => new DiagKey(Diag(r)),",
        "    };",
        "",
        "    sealed record DiagKey(string Text) { public override string ToString() => Text; }",
        "",
        "    static bool IsDecodeError(Exception e) => e is CborContentException or InvalidOperationException",
        "        or OverflowException or FormatException or CborValidationException;",
        "",
        "    /// <summary>The error as a CborDecodeException at the current path.</summary>",
        "    static CborDecodeException Explain(Exception e, string root) => e switch",
        "    {",
        "        CborDecodeException d => d,",
        "        CborValidationException v => new(Steps.ToArray(), v.Description, true, null, e),",
        "        // The reader's own: the bytes aren't well-formed.",
        "        CborContentException => new(Steps.ToArray(), \"well-formed CBOR\", false, null, e) { Found = e.Message },",
        "        _ => new(Steps.ToArray(), Expects.Count > 0 ? Expects[^1] : root, false, null, e),",
        "    };",
        "",
        "    /// <summary>Decodes one item of a type, all of <paramref name=\"data\"/>; an error",
        "    /// says where and why (a <see cref=\"CborDecodeException\"/>).</summary>",
        "    public static T Decode<T>(byte[] data, string type, Func<CborReader, T> decode)",
        "    {",
        "        Steps.Clear();",
        "        Expects.Clear();",
        "        CborDecodeException error;",
        "        try",
        "        {",
        "            var reader = new CborReader(data);",
        "            var value = decode(reader);",
        "            if (reader.BytesRemaining == 0) return value;",
        "            error = new CborDecodeException(Array.Empty<string>(), \"the end of the input\");",
        "            error.Offset = data.Length - reader.BytesRemaining;",
        "            error.Found = Diag(data, error.Offset.Value);",
        "            throw error;",
        "        }",
        "        catch (Exception e) when (IsDecodeError(e) && e is not CborDecodeException { Offset: not null })",
        "        {",
        "            error = Explain(e, type);",
        "        }",
        "        error.Offset = Locate(data, error.Steps);",
        "        if (error.Offset is int at) error.Found ??= Diag(data, at, error.Expected);",
        "        throw error;",
        "    }",
        "",
        "    /// <summary>The byte offset of the item a path names: in a map, <c>.name</c> and",
        "    /// <c>[1]</c> are keys; in an array, <c>[1]</c> is an index.</summary>",
        "    static int? Locate(ReadOnlyMemory<byte> data, IReadOnlyList<string> path)",
        "    {",
        "        try",
        "        {",
        "            var r = new CborReader(data, CborConformanceMode.Lax);",
        "            foreach (var step in path)",
        "            {",
        "                while (r.PeekState() == CborReaderState.Tag) r.ReadTag();",
        "                bool quoted = step.StartsWith(\"[\\\"\");",
        "                if (r.PeekState() == CborReaderState.StartArray && step[0] == '[' && !quoted)",
        "                {",
        "                    r.ReadStartArray();",
        "                    for (int i = int.Parse(step[1..^1]); i > 0; i--) r.SkipValue();",
        "                }",
        "                else if (r.PeekState() == CborReaderState.StartMap)",
        "                {",
        "                    object want = step[0] == '.' ? step[1..]",
        "                        : quoted ? System.Text.Json.JsonSerializer.Deserialize<string>(step[1..^1])!",
        "                        : long.Parse(step[1..^1]);",
        "                    r.ReadStartMap();",
        "                    while (true)",
        "                    {",
        "                        if (r.PeekState() == CborReaderState.EndMap) return null;",
        "                        object? key = r.PeekState() switch",
        "                        {",
        "                            CborReaderState.TextString => r.ReadTextString(),",
        "                            CborReaderState.UnsignedInteger or CborReaderState.NegativeInteger => r.ReadInt64(),",
        "                            _ => null,",
        "                        };",
        "                        if (key is null) r.SkipValue();",
        "                        if (Equals(key, want)) break;",
        "                        r.SkipValue();",
        "                    }",
        "                }",
        "                else return null;",
        "            }",
        "            return data.Length - r.BytesRemaining;",
        "        }",
        "        catch (Exception e) when (IsDecodeError(e) || e is ArgumentException) { return null; }",
        "    }",
        "",
        "    /// <summary>The item at <paramref name=\"offset\"/>, in short diagnostic notation.</summary>",
        "    static string? Diag(ReadOnlyMemory<byte> data, int offset)",
        "    {",
        "        try { return Diag(new CborReader(data[offset..], CborConformanceMode.Lax)); }",
        "        catch (Exception e) when (IsDecodeError(e)) { return null; }",
        "    }",
        "",
        "    /// <summary>What didn't match at <paramref name=\"offset\"/>: a tag's content, unless",
        "    /// the tag was wrong (<c>tag 1</c>); the offset stays the tag's (dgtlrift/cddlc#318).</summary>",
        "    static string? Diag(ReadOnlyMemory<byte> data, int offset, string expected)",
        "    {",
        "        try",
        "        {",
        "            var r = new CborReader(data[offset..], CborConformanceMode.Lax);",
        "            if (!expected.StartsWith(\"tag \")) while (r.PeekState() == CborReaderState.Tag) r.ReadTag();",
        "            return Diag(r);",
        "        }",
        "        catch (Exception e) when (IsDecodeError(e)) { return null; }",
        "    }",
        "",
        "    static string Diag(CborReader r)",
        "    {",
        "        var inv = System.Globalization.CultureInfo.InvariantCulture;",
        "        switch (r.PeekState())",
        "        {",
        "            case CborReaderState.UnsignedInteger: return r.ReadUInt64().ToString(inv);",
        "            case CborReaderState.NegativeInteger: return r.ReadInt64().ToString(inv);",
        "            case CborReaderState.TextString:",
        "                var t = r.ReadTextString();",
        "                var q = (t.Length > 32 ? t[..32] : t).Replace(\"\\\\\", \"\\\\\\\\\").Replace(\"\\\"\", \"\\\\\\\"\");",
        "                return t.Length > 32 ? $\"\\\"{q}...\\\"\" : $\"\\\"{q}\\\"\";",
        "            case CborReaderState.ByteString:",
        "                var b = r.ReadByteString();",
        "                return \"h'\" + Convert.ToHexString(b, 0, Math.Min(b.Length, 16)).ToLowerInvariant() + (b.Length > 16 ? \"...'\" : \"'\");",
        "            case CborReaderState.StartArray: return $\"array({r.ReadStartArray()?.ToString(inv) ?? \"_\"})\";",
        "            case CborReaderState.StartMap: return $\"map({r.ReadStartMap()?.ToString(inv) ?? \"_\"})\";",
        "            case CborReaderState.Tag: return $\"{(ulong)r.ReadTag()}({Diag(r)})\";",
        "            case CborReaderState.Boolean: return r.ReadBoolean() ? \"true\" : \"false\";",
        "            case CborReaderState.Null: return \"null\";",
        "            case CborReaderState.Undefined: return \"undefined\";",
        "            case CborReaderState.HalfPrecisionFloat:",
        "            case CborReaderState.SinglePrecisionFloat:",
        "            case CborReaderState.DoublePrecisionFloat: return r.ReadDouble().ToString(\"R\", inv);",
        "            default: return r.PeekState().ToString();",
        "        }",
        "    }",
        "}",
    ];
    let (close, body) = lines.split_last().expect("lines");
    for l in body {
        if l.is_empty() {
            w.blank();
        } else {
            w.line(l);
        }
    }
    if matched {
        // A record's trial leaves the path as it was (dgtlrift/cddlc#134).
        for l in [
            "",
            "    /// <summary>Whether <paramref name=\"f\"/> reads its item, for a record matched by",
            "    /// type (dgtlrift/cddlc#134); the path is left as it was.</summary>",
            "    public static bool Fits(Func<bool> f)",
            "    {",
            "        int depth = Steps.Count;",
            "        try { return f(); }",
            "        catch (Exception e) when (IsDecodeError(e)) { return false; }",
            "        finally",
            "        {",
            "            Steps.RemoveRange(depth, Steps.Count - depth);",
            "            Expects.RemoveRange(depth, Expects.Count - depth);",
            "        }",
            "    }",
        ] {
            if l.is_empty() { w.blank(); } else { w.line(l); }
        }
    }
    w.line(close);
    w.blank();
}

/// `CddlMatch_.Match`: which items of a record each member takes, when the
/// array's length doesn't say (dgtlrift/cddlc#134). It follows
/// `cddlc_ir::match_record` step for step.
const CS_MATCH: &str = r#"/// <summary>Which items of a record each member takes, when the array's length
/// doesn't say (dgtlrift/cddlc#134): in order, greedily, with backtracking, as
/// CDDL matches a group.</summary>
internal static class CddlMatch_
{
    /// <summary><paramref name="bounds"/>: each member's fewest and most items (-1: no
    /// most). <paramref name="fit"/>(m, i): whether item i is a value of member m.
    /// Returns each member's count, or null with <paramref name="stuck"/> the furthest
    /// item no member takes (n when there are too few).</summary>
    public static int[]? Match(int[][] bounds, int n, Func<int, int, bool> fit, out int stuck)
    {
        int members = bounds.Length;
        var need = new int[members + 1];
        for (int m = members - 1; m >= 0; m--) need[m] = need[m + 1] + bounds[m][0];
        stuck = 0;
        if (n < need[0]) { stuck = n; return null; }
        var memo = new Dictionary<(int, int), bool>();
        var counts = new int[members];
        int far = 0;
        bool Fits(int m, int i)
        {
            if (!memo.TryGetValue((m, i), out var r)) { r = fit(m, i); memo[(m, i)] = r; }
            return r;
        }
        bool Go(int m, int i)
        {
            if (m == members)
            {
                if (i == n) return true;
                far = Math.Max(far, i);
                return false;
            }
            int cap = n - i - need[m + 1];
            if (bounds[m][1] >= 0) cap = Math.Min(cap, bounds[m][1]);
            int run = 0;
            while (run < cap && Fits(m, i + run)) run++;
            if (run < bounds[m][0])
            {
                far = Math.Max(far, i + run);
                return false;
            }
            for (int k = run; k >= bounds[m][0]; k--)
            {
                counts[m] = k;
                if (Go(m + 1, i + k)) return true;
            }
            return false;
        }
        bool ok = Go(0, 0);
        stuck = far;
        return ok ? counts : null;
    }
}"#;

/// Whether any record in the module is matched by type (dgtlrift/cddlc#134).
fn module_matches_records(module: &IrModule) -> bool {
    module
        .types
        .values()
        .any(|d| matches!(d, TypeDef::Struct(s) if cddlc_codegen::record_backtracks(s)))
}

/// Each member's bounds as a C# initializer for `CddlMatch_.Match`.
fn cs_match_bounds(s: &StructDef) -> String {
    let items: Vec<String> = cddlc_codegen::record_member_bounds(s)
        .iter()
        .map(|(min, max)| format!("new[] {{ {min}, {} }}", max.map_or(-1i64, |m| m as i64)))
        .collect();
    format!("new[] {{ {} }}", items.join(", "))
}

// ── Decode helpers ────────────────────────────────────────────────────────────

fn emit_cs_decode_field(
    w: &mut IndentWriter,
    ty: &TypeRef,
    local: &str,
    constraints: &[Constraint],
    field_name: &str,
    occ: &Occurrence,
    opts: &CodegenOptions,
) {
    match occ {
        Occurrence::Optional if cs_optional_nil(ty, occ) => {
            w.line(&format!("reader.ReadNull(); {local} = DBNull.Value;"));
        }
        Occurrence::Optional => {
            w.line(&format!("if (reader.PeekState() == CborReaderState.Null) {{ reader.ReadNull(); {local} = null; }}"));
            w.line("else");
            w.line("{");
            w.indent();
            let inner_expr = cs_decode_expr(ty, opts);
            w.line(&format!("{local} = {inner_expr};"));
            emit_cs_validation(
                w,
                constraints,
                &cs_present_expr(ty, local, opts),
                field_name,
                ty,
                opts,
            );
            w.dedent();
            w.line("}");
        }
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => {
            w.line(&format!("{local} = new List<{}>();", cs_typeref(ty, opts)));
            w.line("{");
            w.indent();
            w.line("var n = reader.ReadStartArray();");
            w.line(&format!("while (n is int k ? {local}.Count < k : reader.PeekState() != CborReaderState.EndArray)"));
            w.indent();
            w.line(&format!("{local}.Add({});", cs_decode_expr(ty, opts)));
            w.dedent();
            w.line("reader.ReadEndArray();");
            w.dedent();
            w.line("}");
        }
        Occurrence::Required => {
            let decode_expr = cs_decode_expr(ty, opts);
            w.line(&format!("{local} = {decode_expr};"));
            emit_cs_validation(w, constraints, local, field_name, ty, opts);
        }
    }
}

fn emit_cs_validation(
    w: &mut IndentWriter,
    constraints: &[Constraint],
    expr: &str,
    field_name: &str,
    ty: &TypeRef,
    opts: &CodegenOptions,
) {
    let exc_name = if opts.is_json() {
        "JsonValidationException"
    } else {
        "CborValidationException"
    };
    for c in constraints {
        if let Some(check) = cs_constraint_check(c, expr, ty) {
            let msg = constraint_description(c);
            w.line(&format!("if (!({check}))"));
            w.indent();
            w.line(&format!(
                "throw new {exc_name}({}, {msg_lit});",
                q_lit(&field_name),
                msg_lit = q_lit(&msg)
            ));
            w.dedent();
        }
    }
}

fn cs_decode_expr(ty: &TypeRef, opts: &CodegenOptions) -> String {
    cs_decode_expr_from(ty, "reader", opts)
}

/// An expression decoding `ty` from the CborReader named `reader`.
fn cs_decode_expr_from(ty: &TypeRef, reader: &str, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Primitive(p) => cs_decode_call(p, reader),
        // Qualified: a member may have the type's name (`Bundle`'s
        // `ExtensionBlock`, RFC 9171), and would hide it inside the class.
        TypeRef::Named(n) => format!(
            "global::{}.{}.Decode({reader})",
            CS_NS.with(|ns| ns.borrow().clone()),
            to_pascal_case(n)
        ),
        TypeRef::Tagged(tag, inner) => {
            let r = format!("{reader}1");
            format!(
                "Cddl_.Tagged({reader}, {}UL, {r} => {})",
                tag.0,
                cs_decode_expr_from(inner, &r, opts)
            )
        }
        // A type or null: null, or else that type, whose own error (with its
        // path below this one) is the error: a choice would report it here
        // (dgtlrift/cddlc#318).
        TypeRef::Choice(alts)
            if alts.len() == 2
                && alts
                    .iter()
                    .filter(|a| matches!(a, TypeRef::Primitive(Primitive::Null)))
                    .count()
                    == 1 =>
        {
            let t = alts
                .iter()
                .find(|a| !matches!(a, TypeRef::Primitive(Primitive::Null)))
                .expect("one is not null");
            let call = format!(
                "({reader}.PeekState() == CborReaderState.Null ? (object?)Cddl_.ReadNull({reader}) : (object?){})",
                cs_decode_expr_from(t, reader, opts)
            );
            match cs_typeref(ty, opts).as_str() {
                "object" => call,
                t => format!("({t}){call}"),
            }
        }
        TypeRef::Choice(alts) => {
            let r = format!("{reader}1");
            let tries: Vec<String> = alts
                .iter()
                .map(|a| format!("{r} => (object?){}", cs_decode_expr_from(a, &r, opts)))
                .collect();
            let call = format!(
                "Cddl_.Choice({reader}, {}, {})",
                q_lit(&cddlc_codegen::cddl_type_text(ty)),
                tries.join(", ")
            );
            match cs_typeref(ty, opts).as_str() {
                "object" => call,
                t => format!("({t}){call}"),
            }
        }
    }
}

fn cs_decode_call(p: &Primitive, reader: &str) -> String {
    match p {
        Primitive::Bool => format!("{reader}.ReadBoolean()"),
        Primitive::Null => format!("Cddl_.ReadNull({reader})"),
        Primitive::Undefined => format!("Cddl_.ReadUndefined({reader})"),
        Primitive::Uint => format!("{reader}.ReadUInt64()"),
        Primitive::Int => format!("{reader}.ReadInt64()"),
        Primitive::Float16 => format!("(float){reader}.ReadHalf()"),
        Primitive::Float32 => format!("{reader}.ReadSingle()"),
        Primitive::Float64 | Primitive::Float => format!("{reader}.ReadDouble()"),
        Primitive::Tstr => format!("{reader}.ReadTextString()"),
        Primitive::Bstr => format!("{reader}.ReadByteString()"),
        // The whole item's encoding.
        Primitive::Any => format!("{reader}.ReadEncodedValue().ToArray()"),
    }
}

// ── Constraint checks ─────────────────────────────────────────────────────────

/// A C# boolean expression checking `c` on `expr`, a value of type `ty`.
/// The lower bound is always inclusive; `inclusive` is the upper bound's.
fn cs_constraint_check(c: &Constraint, expr: &str, ty: &TypeRef) -> Option<String> {
    let p = match cs_base(ty) {
        TypeRef::Primitive(p) => Some(p.clone()),
        _ => None,
    };
    let is_uint = matches!(p, Some(Primitive::Uint));
    let is_int = matches!(p, Some(Primitive::Int));
    let is_float = matches!(
        p,
        Some(Primitive::Float16 | Primitive::Float32 | Primitive::Float64 | Primitive::Float)
    );
    let numeric = is_uint || is_int || is_float;
    let len = match p {
        Some(Primitive::Tstr) => Some(format!("System.Text.Encoding.UTF8.GetByteCount({expr})")),
        Some(Primitive::Bstr) => Some(format!("{expr}.Length")),
        _ => None,
    };
    let join = |parts: Vec<String>| {
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" && "))
        }
    };
    // A bound written as a literal of the value's own type.
    let lit = |n: i128| -> String {
        if is_uint {
            format!("{n}UL")
        } else if is_int {
            format!("{n}L")
        } else {
            format!("{n}.0")
        }
    };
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
                parts.push(format!("{expr} >= {}", lit(lo as i128)));
            }
            match max {
                Some(hi) if is_uint && *hi < 0 => return Some("false".into()),
                Some(hi) => parts.push(format!("{expr} {le} {}", lit(*hi as i128))),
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
            if min.is_some_and(|lo| is_int && lo > i64::MAX as u64) {
                return Some("false".into());
            }
            if let Some(lo) = min.filter(|lo| *lo > 0) {
                parts.push(format!("{expr} >= {}", lit(lo as i128)));
            }
            if let Some(hi) = max.filter(|hi| !is_int || *hi <= i64::MAX as u64) {
                parts.push(format!("{expr} {le} {}", lit(hi as i128)));
            }
            join(parts)
        }
        Constraint::ValueRangeF64 {
            min,
            max,
            min_inclusive,
            max_inclusive,
        } if is_float => {
            let (ge, le) = cddlc_codegen::float_cmp(*min_inclusive, *max_inclusive);
            let mut parts = Vec::new();
            if let Some(lo) = min {
                parts.push(format!("{expr} {ge} {lo:?}"));
            }
            if let Some(hi) = max {
                parts.push(format!("{expr} {le} {hi:?}"));
            }
            join(parts)
        }
        // A byte string is compared by its bytes: `==` on a `byte[]`
        // compares references (dgtlrift/cddlc#352).
        Constraint::Eq(LiteralValue::Bytes(b)) | Constraint::Ne(LiteralValue::Bytes(b))
            if matches!(p, Some(Primitive::Bstr)) =>
        {
            let same = format!(
                "System.Linq.Enumerable.SequenceEqual({expr}, {})",
                cs_bytes(b)
            );
            Some(if matches!(c, Constraint::Eq(_)) {
                same
            } else {
                format!("!{same}")
            })
        }
        Constraint::Eq(v) | Constraint::Ne(v) => {
            let l = match (v, p) {
                (LiteralValue::Bool(_), Some(Primitive::Bool))
                | (LiteralValue::Text(_), Some(Primitive::Tstr)) => cs_literal(v),
                (LiteralValue::Uint(n), _) if numeric => lit(*n as i128),
                (LiteralValue::Int(n), _) if is_int || is_float => lit(*n as i128),
                (LiteralValue::Float(f), _) if is_float => format!("{f:?}"),
                _ => return None,
            };
            let op = if matches!(c, Constraint::Eq(_)) {
                "=="
            } else {
                "!="
            };
            Some(format!("{expr} {op} {l}"))
        }
        Constraint::Regexp { hook: Some(h), .. } => Some(format!("{h}({expr})")),
        // `.regexp` without a hook: the whole text matches (.NET's grammar).
        Constraint::Regexp {
            pattern,
            hook: None,
        } if matches!(p, Some(Primitive::Tstr)) => Some(format!(
            "System.Text.RegularExpressions.Regex.IsMatch({expr}, @\"\\A(?:{})\\z\")",
            pattern.replace('"', "\"\"")
        )),
        // `.bits` (dgtlrift/cddlc#107): no bit outside the mask is set.
        Constraint::Bits(bits) if is_uint => Some(format!(
            "({expr} & ~{:#x}UL) == 0",
            cddlc_codegen::bits_mask_u64(bits)
        )),
        Constraint::Bits(bits) if matches!(p, Some(Primitive::Bstr)) => {
            let m = cddlc_codegen::bits_mask_bytes(bits);
            let bytes = m
                .iter()
                .map(|b| format!("{b:#04x}"))
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!(
                "System.Linq.Enumerable.All(System.Linq.Enumerable.Select({expr}, (b, i) => (b & ~(i < {n} ? new byte[] {{ {bytes} }}[i] : 0)) == 0), ok => ok)",
                n = m.len(),
            ))
        }
        _ => None,
    }
}

/// Before decoding an item: its step of the path and the type it expects,
/// for a decode error (dgtlrift/cddlc#164); `cs_leave` after.
fn cs_enter(w: &mut IndentWriter, step: &str, ty: &TypeRef) {
    w.line(&format!(
        "Cddl_.Enter({step}, {});",
        q_lit(&cddlc_codegen::cddl_type_text(ty))
    ));
}

fn cs_leave(w: &mut IndentWriter) {
    w.line("Cddl_.Leave();");
}

fn constraint_description(c: &Constraint) -> String {
    cddlc_codegen::constraint_description(c)
}

fn cs_literal(v: &LiteralValue) -> String {
    match v {
        LiteralValue::Bool(b) => b.to_string().to_lowercase(),
        LiteralValue::Null => "null".into(),
        LiteralValue::Uint(n) => format!("{n}UL"),
        LiteralValue::Int(n) => format!("{n}L"),
        LiteralValue::Float(f) => format!("{f:?}"),
        LiteralValue::Text(s) => format!("{s_lit}", s_lit = q_lit(&s)),
        LiteralValue::Bytes(b) => cs_bytes(b),
    }
}

/// A `byte[]` expression holding these bytes.
fn cs_bytes(b: &[u8]) -> String {
    if b.is_empty() {
        return "System.Array.Empty<byte>()".into();
    }
    format!(
        "new byte[] {{ {} }}",
        b.iter()
            .map(|x| format!("{x:#04x}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

// ── C# type helpers ───────────────────────────────────────────────────────────

fn cs_field_type(ty: &TypeRef, occ: &Occurrence, opts: &CodegenOptions) -> String {
    if cs_optional_nil(ty, occ) {
        return "DBNull?".into();
    }
    let base = cs_typeref(ty, opts);
    match occ {
        Occurrence::Optional => format!("{base}?"),
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => format!("List<{base}>"),
        Occurrence::Required => base,
    }
}

fn cs_default_value(ty: &TypeRef, occ: &Occurrence, opts: &CodegenOptions) -> String {
    match occ {
        Occurrence::Optional => "null".into(),
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => format!("new List<{}>() ", cs_typeref(ty, opts)),
        Occurrence::Required => cs_type_default(ty, opts),
    }
}

fn cs_type_default(ty: &TypeRef, opts: &CodegenOptions) -> String {
    match ty {
        TypeRef::Primitive(p) => match p {
            Primitive::Bool => "false".into(),
            Primitive::Uint => "0UL".into(),
            Primitive::Int => "0L".into(),
            Primitive::Float16 | Primitive::Float32 => "0.0f".into(),
            Primitive::Float64 | Primitive::Float => "0.0".into(),
            Primitive::Tstr => "string.Empty".into(),
            Primitive::Bstr => "Array.Empty<byte>()".into(),
            // `null`, as an item or a JSON value: an empty one is neither.
            Primitive::Any if opts.is_json() => "JsonDocument.Parse(\"null\").RootElement".into(),
            Primitive::Any => "new byte[] { 0xf6 }".into(),
            Primitive::Null | Primitive::Undefined => "null!".into(),
        },
        TypeRef::Named(n) => format!("{}.Default", to_pascal_case(n)),
        TypeRef::Tagged(_, inner) => cs_type_default(inner, opts),
        TypeRef::Choice(cs) => cs
            .first()
            .map(|c| cs_type_default(c, opts))
            .unwrap_or_else(|| "null!".into()),
    }
}

/// A decoder's local for a member: `m_` and its snake_case name. The prefix
/// keeps it apart from C#'s keywords (`ref`, `params`) and from the decoder's
/// own locals (`reader`, `length`, `count`, `key`, `i`, `k`), so a member
/// with one of those names still compiles.
fn cs_local(name: &str) -> String {
    format!("m_{}", to_snake_case(name))
}

fn cs_typeref(ty: &TypeRef, opts: &CodegenOptions) -> String {
    match ty {
        // `any` (dgtlrift/cddlc#178): the item's CBOR encoding (`byte[]`), or
        // any JSON value.
        TypeRef::Primitive(Primitive::Any) if opts.is_json() => "JsonElement".into(),
        TypeRef::Primitive(p) => cs_primitive(p).to_owned(),
        TypeRef::Named(n) => to_pascal_case(n),
        TypeRef::Tagged(_, inner) => cs_typeref(inner, opts),
        // One C# type if every alternative has it, otherwise `object`.
        TypeRef::Choice(cs) => {
            let mut tys: Vec<String> = cs.iter().map(|c| cs_typeref(c, opts)).collect();
            tys.dedup();
            if tys.len() == 1 {
                tys.remove(0)
            } else {
                "object".into()
            }
        }
    }
}

fn cs_primitive(p: &Primitive) -> &'static str {
    match p {
        Primitive::Bool => "bool",
        Primitive::Null | Primitive::Undefined => "object",
        Primitive::Uint => "ulong",
        Primitive::Int => "long",
        Primitive::Float16 => "float",
        Primitive::Float32 => "float",
        Primitive::Float64 | Primitive::Float => "double",
        Primitive::Tstr => "string",
        Primitive::Bstr | Primitive::Any => "byte[]",
    }
}

// ── Test file ─────────────────────────────────────────────────────────────────

fn emit_tests(module: &IrModule, opts: &CodegenOptions) -> String {
    let name = module.name.as_str();
    let ns = to_pascal_case(name);
    let mut w = IndentWriter::new(4);

    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// xUnit roundtrip tests");
    w.blank();
    w.line("using System;");
    w.line("using System.Collections.Generic;");
    if opts.is_json() {
        w.line("using System.Text.Json;");
    } else {
        w.line("using System.Formats.Cbor;");
    }
    w.line("using Xunit;");
    w.blank();
    w.line(&format!("namespace {ns}.Tests;"));
    w.blank();
    w.line("public sealed class RoundtripTests");
    w.line("{");
    w.indent();

    for (_, def) in &module.types {
        emit_type_tests(&mut w, def, module, opts);
        w.blank();
    }

    w.dedent();
    w.line("}");
    w.finish()
}

fn emit_type_tests(w: &mut IndentWriter, def: &TypeDef, module: &IrModule, opts: &CodegenOptions) {
    match def {
        TypeDef::Struct(s) => emit_struct_tests(w, module, s, opts),
        TypeDef::Enum(e) => emit_enum_tests(w, e, module, opts),
        TypeDef::Alias(a) => emit_alias_tests(w, a, opts),
        TypeDef::Array(a) => emit_array_tests(w, a, opts),
        TypeDef::Map(m) => emit_map_tests(w, m, opts),
    }
}

fn emit_struct_tests(
    w: &mut IndentWriter,
    module: &IrModule,
    s: &StructDef,
    opts: &CodegenOptions,
) {
    let type_name = to_pascal_case(&s.name);
    let test_pfx = to_pascal_case(&s.name);

    // Tier 1: default roundtrip
    w.line("[Fact]");
    w.line(&format!("public void {test_pfx}_Roundtrip_Default()"));
    w.line("{");
    w.indent();
    w.line(&format!("var original = new {type_name}"));
    w.line("{");
    w.indent();
    for f in &s.fields {
        let pname = to_pascal_case(&f.name);
        let val = match &f.occurrence {
            Occurrence::Optional => "null".into(),
            Occurrence::Required if !f.constraints.is_empty() => {
                cs_valid_constrained_value(&f.constraints, &f.ty, opts)
            }
            occ if cddlc_codegen::repeat_bounds(occ).0 > 0 => cs_needed_items(f, opts),
            occ => cs_default_value(&f.ty, occ, opts).trim().to_owned(),
        };
        w.line(&format!("{pname} = {val},"));
    }
    emit_test_rests(w, s, false, opts);
    w.dedent();
    w.line("};");
    if opts.is_json() {
        emit_roundtrip_assert_json(w, &type_name);
    } else {
        emit_roundtrip_assert(w, &type_name);
    }
    w.dedent();
    w.line("}");
    w.blank();

    // Tier 2: explicit values
    w.line("[Fact]");
    w.line(&format!("public void {test_pfx}_Roundtrip_Explicit()"));
    w.line("{");
    w.indent();
    w.line(&format!("var original = new {type_name}"));
    w.line("{");
    w.indent();
    for f in &s.fields {
        let pname = to_pascal_case(&f.name);
        let val = match &f.occurrence {
            Occurrence::Required if !f.constraints.is_empty() => {
                cs_valid_constrained_value(&f.constraints, &f.ty, opts)
            }
            occ if cddlc_codegen::repeat_bounds(occ).0 > 0 => cs_needed_items(f, opts),
            occ => cs_explicit_value(&f.ty, occ, opts),
        };
        w.line(&format!("{pname} = {val},"));
    }
    emit_test_rests(w, s, true, opts);
    w.dedent();
    w.line("};");
    if opts.is_json() {
        emit_roundtrip_assert_json(w, &type_name);
    } else {
        emit_roundtrip_assert(w, &type_name);
    }
    // Decoding keeps the order the other entries came in (dgtlrift/cddlc#136).
    if !s.more_rests.is_empty() && !opts.is_json() {
        let n = wire_order_names(module, s);
        w.line(&format!(
            "Assert.Equal(original.{o}().Select(o => $\"{{o.Member}} {{o.Key}}\"), decoded.{o}().Select(o => $\"{{o.Member}} {{o.Key}}\"));",
            o = n.others
        ));
        w.line(&format!(
            "Assert.Equal(decoded.{}().Count, decoded.{}.Count);",
            n.others, n.order
        ));
    }
    w.dedent();
    w.line("}");

    // An array where the map belongs: the error says where (the root) and
    // what was found (dgtlrift/cddlc#164).
    if !opts.is_json() && s.tagged.is_none() && matches!(s.encoding, cddlc_ir::StructEncoding::Map)
    {
        w.blank();
        w.line("[Fact]");
        w.line(&format!("public void {test_pfx}_DecodeError_SaysWhere()"));
        w.line("{");
        w.indent();
        w.line(&format!(
            "var e = Assert.Throws<CborDecodeException>(() => {type_name}.FromCbor(new byte[] {{ 0x80 }}));"
        ));
        w.line("Assert.Equal(\"$\", e.Path);");
        w.line("Assert.Equal(0, e.Offset);");
        w.line("Assert.Equal(\"array(0)\", e.Found);");
        w.dedent();
        w.line("}");
    }

    if !opts.is_json() {
        if let Some(tag) = s.tagged {
            w.blank();
            w.line("[Fact]");
            w.line(&format!("public void {test_pfx}_Encode_HasTag_{}()", tag.0));
            w.line("{");
            w.indent();
            w.line(&format!("var obj = {type_name}.Default;"));
            w.line("var writer = new CborWriter();");
            w.line("obj.Encode(writer);");
            w.line("var bytes = writer.Encode();");
            w.line(&format!("// First bytes should contain tag {}", tag.0));
            w.line("Assert.NotEmpty(bytes);");
            w.dedent();
            w.line("}");
        }
    }
}

/// With several members with computed keys, the entries each needs, with keys
/// the members before it don't take (dgtlrift/cddlc#136): a primitive key
/// each; the first member gets one more when `explicit`.
fn emit_test_rests(w: &mut IndentWriter, s: &StructDef, explicit: bool, opts: &CodegenOptions) {
    if s.more_rests.is_empty() {
        return;
    }
    for (n, r) in s.rest.iter().chain(&s.more_rests).enumerate() {
        let min = cddlc_ir::member_bounds(&r.occurrence).0 as usize;
        let count = if n == 0 && explicit { min.max(1) } else { min };
        let entries: Vec<String> = (0..count)
            .filter_map(|j| {
                let base = 1000 + 100 * n + j;
                let k = match &r.key_ty {
                    TypeRef::Primitive(Primitive::Tstr) => {
                        q_lit(&cddlc_codegen::rest_text_key(s, n, j))
                    }
                    _ if text_rest(r) => q_lit(&format!("other-key-{n}-{j}")),
                    TypeRef::Primitive(Primitive::Uint) => format!("{base}UL"),
                    TypeRef::Primitive(Primitive::Int) => format!("-{base}L"),
                    _ => return None,
                };
                let v = cs_default_value(&r.val_ty, &Occurrence::Required, opts);
                Some(format!("[{k}] = {}", v.trim()))
            })
            .collect();
        if !entries.is_empty() {
            w.line(&format!(
                "{} = new() {{ {} }},",
                to_pascal_case(&r.name),
                entries.join(", ")
            ));
        }
    }
}

fn emit_enum_tests(w: &mut IndentWriter, e: &EnumDef, _module: &IrModule, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&e.name);

    for v in &e.variants {
        let vname = cddlc_codegen::csharp_variant_name(&v.name);
        w.line("[Fact]");
        w.line(&format!("public void {type_name}_{vname}_Roundtrip()"));
        w.line("{");
        w.indent();
        let value = cs_explicit_value(&v.ty, &Occurrence::Required, opts);
        let construct = match (enum_literal(v).is_some(), opts.is_json()) {
            (true, false) => format!("{type_name}.{vname}.Instance"),
            (true, true) => format!("{type_name}.Create{vname}()"),
            (false, false) => format!("new {type_name}.{vname}({value})"),
            (false, true) => format!("{type_name}.Create{vname}({value})"),
        };
        w.line(&format!("{type_name} original = {construct};"));
        if opts.is_json() {
            emit_roundtrip_assert_json(w, &type_name);
        } else {
            emit_roundtrip_assert(w, &type_name);
        }
        // A map variant with the same members as an earlier one decodes as
        // that one; the encodings, compared above, are the same
        // (dgtlrift/cddlc#192).
        // Alternatives may overlap (one with the same members as an earlier
        // one, dgtlrift/cddlc#192, or one that takes any map, WebDriver BiDi's
        // `EmptyResult = { Extensible }`): the encodings, compared above, are
        // what must match, not the variant decoded.
        w.dedent();
        w.line("}");
        w.blank();
    }
}

fn emit_alias_tests(w: &mut IndentWriter, a: &AliasDef, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&a.name);

    w.line("[Fact]");
    w.line(&format!("public void {type_name}_Roundtrip_Default()"));
    w.line("{");
    w.indent();

    // For constrained aliases, produce a valid value
    let val = if a.constraints.is_empty() {
        cs_type_default(&a.ty, opts)
    } else {
        cs_valid_constrained_value(&a.constraints, &a.ty, opts)
    };

    if a.constraints.is_empty() && a.tagged.is_none() {
        w.line(&format!(
            "var original = new {type_name} {{ Value = {val} }};"
        ));
    } else {
        w.line(&format!("var original = new {type_name}({val});"));
    }
    if opts.is_json() {
        emit_roundtrip_assert_json(w, &type_name);
    } else {
        emit_roundtrip_assert(w, &type_name);
    }
    w.dedent();
    w.line("}");

    // Constraint rejection test
    if let Some(bad) = cs_invalid_constrained_value(&a.constraints, &a.ty, opts) {
        w.blank();
        w.line("[Fact]");
        w.line(&format!(
            "public void {type_name}_Invalid_ThrowsValidation()"
        ));
        w.line("{");
        w.indent();
        let exc_name = if opts.is_json() {
            "JsonValidationException"
        } else {
            "CborValidationException"
        };
        w.line(&format!(
            "Assert.Throws<{exc_name}>(() => new {type_name}({bad}));"
        ));
        w.dedent();
        w.line("}");
    }
}

fn emit_array_tests(w: &mut IndentWriter, a: &ArrayDef, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&a.name);

    w.line("[Fact]");
    w.line(&format!("public void {type_name}_Roundtrip_Empty()"));
    w.line("{");
    w.indent();
    // Its `Default`: the fewest items it needs (dgtlrift/cddlc#505).
    w.line(&format!("var original = {type_name}.Default;"));
    if opts.is_json() {
        emit_roundtrip_assert_json(w, &type_name);
    } else {
        emit_roundtrip_assert(w, &type_name);
    }
    w.dedent();
    w.line("}");
}

fn emit_map_tests(w: &mut IndentWriter, m: &MapDef, opts: &CodegenOptions) {
    let type_name = to_pascal_case(&m.name);

    // Not when it needs an entry (dgtlrift/cddlc#505).
    if cddlc_codegen::may_be_empty(&m.occurrence) {
        w.line("[Fact]");
        w.line(&format!("public void {type_name}_Roundtrip_Empty()"));
        w.line("{");
        w.indent();
        w.line(&format!("var original = new {type_name}();"));
        if opts.is_json() {
            emit_roundtrip_assert_json(w, &type_name);
        } else {
            emit_roundtrip_assert(w, &type_name);
        }
        w.line("Assert.Empty(decoded.Entries);");
        w.dedent();
        w.line("}");
        w.blank();
    }

    w.line("[Fact]");
    w.line(&format!("public void {type_name}_Roundtrip_Entry()"));
    w.line("{");
    w.indent();
    w.line(&format!("var original = new {type_name}();"));
    w.line(&format!(
        "original.Entries.Add({}, {});",
        cs_type_default(&m.key_ty, opts),
        cs_type_default(&m.val_ty, opts)
    ));
    if opts.is_json() {
        emit_roundtrip_assert_json(w, &type_name);
    } else {
        emit_roundtrip_assert(w, &type_name);
    }
    w.line("Assert.Single(decoded.Entries);");
    w.dedent();
    w.line("}");
}

/// Encode, decode, and check that the decoded value encodes to the same bytes.
fn emit_roundtrip_assert(w: &mut IndentWriter, type_name: &str) {
    w.line("var writer = new CborWriter();");
    w.line("original.Encode(writer);");
    w.line("var bytes = writer.Encode();");
    w.line("var reader = new CborReader(bytes);");
    w.line(&format!("var decoded = {type_name}.Decode(reader);"));
    w.line("Assert.Equal(0, reader.BytesRemaining);");
    w.line("var again = new CborWriter();");
    w.line("decoded.Encode(again);");
    w.line("Assert.Equal(Convert.ToHexString(bytes), Convert.ToHexString(again.Encode()));");
}

fn emit_roundtrip_assert_json(w: &mut IndentWriter, type_name: &str) {
    w.line("var bytes = original.ToJson();");
    w.line(&format!("var decoded = {type_name}.FromJson(bytes);"));
    w.line("Assert.Equal(System.Text.Encoding.UTF8.GetString(bytes), System.Text.Encoding.UTF8.GetString(decoded.ToJson()));");
}

// ── Test value helpers ────────────────────────────────────────────────────────

/// A repeated member's test value with as many items as it needs (`+`: one;
/// dgtlrift/cddlc#134).
fn cs_needed_items(f: &cddlc_ir::FieldDef, opts: &CodegenOptions) -> String {
    let min = cddlc_codegen::repeat_bounds(&f.occurrence).0;
    let item = cs_explicit_value(&f.ty, &Occurrence::Required, opts);
    let items: Vec<String> = (0..min).map(|_| item.clone()).collect();
    format!(
        "new List<{}> {{ {} }}",
        cs_typeref(&f.ty, opts),
        items.join(", ")
    )
}

fn cs_explicit_value(ty: &TypeRef, occ: &Occurrence, opts: &CodegenOptions) -> String {
    match occ {
        Occurrence::Optional => "null".into(),
        Occurrence::ZeroOrMore { .. }
        | Occurrence::OneOrMore { .. }
        | Occurrence::Bounded { .. } => format!("new List<{}>() ", cs_typeref(ty, opts)),
        Occurrence::Required => match ty {
            TypeRef::Primitive(Primitive::Uint) => "42UL".into(),
            TypeRef::Primitive(Primitive::Int) => "-1L".into(),
            TypeRef::Primitive(Primitive::Float32 | Primitive::Float16) => "3.14f".into(),
            TypeRef::Primitive(Primitive::Float64 | Primitive::Float) => "3.14".into(),
            TypeRef::Primitive(Primitive::Bool) => "true".into(),
            TypeRef::Primitive(Primitive::Tstr) => "\"hello\"".into(),
            TypeRef::Primitive(Primitive::Bstr) => "new byte[] { 0x01, 0x02 }".into(),
            // An item that isn't a byte string, `[1, "a"]` (dgtlrift/cddlc#178).
            TypeRef::Primitive(Primitive::Any) if opts.is_json() => {
                "JsonDocument.Parse(\"[1,\\\"a\\\"]\").RootElement".into()
            }
            TypeRef::Primitive(Primitive::Any) => "new byte[] { 0x82, 0x01, 0x61, 0x61 }".into(),
            TypeRef::Tagged(_, inner) => cs_explicit_value(inner, occ, opts),
            TypeRef::Choice(cs) if !cs.is_empty() => cs_explicit_value(&cs[0], occ, opts),
            _ => cs_type_default(ty, opts),
        },
    }
}

/// A value of `ty` that satisfies `constraints` (literal, size and range).
fn cs_valid_constrained_value(
    constraints: &[Constraint],
    ty: &TypeRef,
    opts: &CodegenOptions,
) -> String {
    let p = match cs_base(ty) {
        TypeRef::Primitive(p) => p.clone(),
        _ => return cs_type_default(ty, opts),
    };
    if let Some(lit) = constraints.iter().find_map(|c| match c {
        Constraint::Eq(LiteralValue::Bytes(_)) if !matches!(p, Primitive::Bstr) => None,
        Constraint::Eq(LiteralValue::Uint(n)) if matches!(p, Primitive::Int) => {
            Some(format!("{n}L"))
        }
        Constraint::Eq(l) => Some(cs_literal(l)),
        _ => None,
    }) {
        return lit;
    }
    // A `.regexp`: the shortest text it accepts.
    if matches!(p, Primitive::Tstr) {
        if let Some(t) = constraints.iter().find_map(|c| match c {
            Constraint::Regexp { pattern, .. } => cddlc_codegen::regexp_sample(pattern),
            _ => None,
        }) {
            return format!("{t_lit}", t_lit = q_lit(&t));
        }
    }
    // Sizes: the smallest allowed.
    let size = constraints.iter().find_map(|c| match c {
        Constraint::SizeExact(n) => Some(*n),
        Constraint::SizeRange { min, .. } => Some(min.unwrap_or(0)),
        _ => None,
    });
    match (&p, size) {
        (Primitive::Tstr, Some(n)) => return format!("new string('a', {n})"),
        (Primitive::Bstr, Some(n)) => return format!("new byte[{n}]"),
        _ => {}
    }
    // A float inside its bounds (dgtlrift/cddlc#360).
    if let Some(v) = cddlc_ir::float_range_sample(constraints, 0.0) {
        match p {
            Primitive::Float32 | Primitive::Float16 => return format!("{v:?}f"),
            Primitive::Float64 | Primitive::Float => return format!("{v:?}"),
            _ => {}
        }
    }
    // Ranges: the lower bound, or 0 when it's allowed, or the upper bound.
    for c in constraints {
        let (min, max, inclusive): (Option<i128>, Option<i128>, bool) = match c {
            Constraint::ValueRangeInt {
                min,
                max,
                inclusive,
            } => (min.map(i128::from), max.map(i128::from), *inclusive),
            Constraint::ValueRangeUint {
                min,
                max,
                inclusive,
            } => (min.map(i128::from), max.map(i128::from), *inclusive),
            _ => continue,
        };
        let v = match (min, max) {
            (Some(lo), _) => lo,
            (None, Some(hi)) if hi > 0 || (hi == 0 && inclusive) => 0,
            (None, Some(hi)) => {
                if inclusive {
                    hi
                } else {
                    hi - 1
                }
            }
            (None, None) => 0,
        };
        return match p {
            Primitive::Uint => format!("{}UL", v.max(0)),
            Primitive::Int => format!("{v}L"),
            Primitive::Float32 | Primitive::Float16 => format!("{v}.0f"),
            Primitive::Float64 | Primitive::Float => format!("{v}.0"),
            _ => cs_type_default(ty, opts),
        };
    }
    cs_type_default(ty, opts)
}

/// A value of `ty` that breaks one of `constraints`, if there's one to build.
fn cs_invalid_constrained_value(
    constraints: &[Constraint],
    ty: &TypeRef,
    _opts: &CodegenOptions,
) -> Option<String> {
    let TypeRef::Primitive(p) = cs_base(ty) else {
        return None;
    };
    let num = |v: i128| -> Option<String> {
        match p {
            Primitive::Uint if v >= 0 && v <= u64::MAX as i128 => Some(format!("{v}UL")),
            Primitive::Int if v >= i64::MIN as i128 && v <= i64::MAX as i128 => {
                Some(format!("{v}L"))
            }
            _ => None,
        }
    };
    let sized = |n: usize| -> Option<String> {
        match p {
            Primitive::Tstr => Some(format!("new string('a', {n})")),
            Primitive::Bstr => Some(format!("new byte[{n}]")),
            _ => None,
        }
    };
    constraints.iter().find_map(|c| match c {
        Constraint::SizeExact(n) => sized(n + 1),
        Constraint::SizeRange { min, max } => max
            .and_then(|hi| sized(hi + 1))
            .or_else(|| min.filter(|lo| *lo > 0).and_then(|lo| sized(lo - 1))),
        Constraint::ValueRangeInt {
            min,
            max,
            inclusive,
        } => {
            let (min, max) = (min.map(i128::from), max.map(i128::from));
            max.and_then(|hi| num(if *inclusive { hi + 1 } else { hi }))
                .or_else(|| min.and_then(|lo| num(lo - 1)))
        }
        Constraint::ValueRangeUint {
            min,
            max,
            inclusive,
        } => {
            let (min, max) = (min.map(i128::from), max.map(i128::from));
            max.and_then(|hi| num(if *inclusive { hi + 1 } else { hi }))
                .or_else(|| min.and_then(|lo| num(lo - 1)))
        }
        _ => None,
    })
}

fn emit_doc_comment(w: &mut IndentWriter, doc: Option<&str>) {
    cddlc_codegen::emit_doc_lines(w, doc, cddlc_codegen::DocStyle::CSharpXml);
}

/// Text as a C# string literal: control characters as `\uXXXX`, not Rust's
/// `\u{7}` (dgtlrift/cddlc#137).
fn q_lit<S: AsRef<str> + ?Sized>(s: &S) -> String {
    cddlc_codegen::string_literal(s.as_ref(), cddlc_codegen::StringSyntax::CSharp)
}
