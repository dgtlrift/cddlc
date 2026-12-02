//! Reference applications (dgtlrift/cddlc#163, #164): a small CLI per
//! language that wraps the generated library for one schema, with the same
//! interface in every language, so any one can check another's bytes.
//!
//! ```text
//! refapp types                                  the CDDL types it knows
//! refapp decode    --type T --in x.cbor [--out y.cbor] [--report r.json]
//! refapp roundtrip --type T --in x.cbor [--out y.cbor] [--report r.json]
//! ```
//!
//! `decode` decodes the item and encodes it again; `roundtrip` does the same
//! and fails when the bytes differ. Each writes a report (`docs/interop.md`,
//! `docs/interop-report.schema.json`), to `--report` or standard output, and
//! exits 0 when the outcome is `ok`, 1 on a decode error or a mismatch, 2 on
//! a usage error and 3 on a crash (an encode failure).

use cddlc_codegen::{to_pascal_case, to_snake_case, CodegenOptions, GeneratedFile, IndentWriter};
use cddlc_ir::IrModule;

/// The module's types, by CDDL name, with each language's name for them.
fn types(module: &IrModule) -> Vec<String> {
    module.types.keys().map(|k| k.to_string()).collect()
}

/// The name a backend gives a type, after its renames.
fn renamed(
    name: &str,
    renames: &std::collections::HashMap<smol_str::SmolStr, smol_str::SmolStr>,
) -> String {
    to_pascal_case(renames.get(name).map(|s| s.as_str()).unwrap_or(name))
}

/// The reference applications for C++, C# and Python.
pub fn files(
    module: &IrModule,
    dir: &str,
    cpp: bool,
    csharp: bool,
    python: bool,
    opts: &CodegenOptions,
) -> Vec<GeneratedFile> {
    let mut out = Vec::new();
    if python {
        out.push(GeneratedFile {
            path: format!("{dir}/python/refapp.py"),
            content: python_app(module, opts),
        });
    }
    if cpp {
        out.push(GeneratedFile {
            path: format!("{dir}/cpp/refapp.cpp"),
            content: cpp_app(module, opts),
        });
    }
    if csharp {
        let pkg = format!("{}-cbor", module.name);
        out.push(GeneratedFile {
            path: format!("{dir}/csharp/refapp/Program.cs"),
            content: csharp_app(module, opts),
        });
        out.push(GeneratedFile {
            path: format!("{dir}/csharp/refapp/{pkg}.RefApp.csproj"),
            content: csharp_project(&pkg, opts),
        });
    }
    out
}

// ── Python ────────────────────────────────────────────────────────────────────

fn python_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut w = IndentWriter::new(4);
    w.line("#!/usr/bin/env python3");
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Hash) {
        w.line(&l);
    }
    w.line("\"\"\"Reference application (Python): decodes, re-encodes and reports.\"\"\"");
    w.blank();
    w.line("import json");
    w.line("import sys");
    w.blank();
    w.line(&format!("import {} as lib", to_snake_case(&module.name)));
    w.blank();
    w.line("TYPES = {");
    w.indent();
    let none = Default::default();
    for t in types(module) {
        w.line(&format!("{t:?}: lib.{},", renamed(&t, &none)));
    }
    w.dedent();
    w.line("}");
    w.blank();
    w.line(PYTHON_MAIN);
    w.finish()
}

const PYTHON_MAIN: &str = r#"
def run(cmd, args):
    kind, path, out, report_path = args.get("--type"), args.get("--in"), args.get("--out"), args.get("--report")
    if kind not in TYPES or path is None:
        print("refapp: --type <one of `refapp types`> and --in <file> are required", file=sys.stderr)
        return 2
    data = open(path, "rb").read()
    report = {"language": "python", "type": kind, "command": cmd, "input": data.hex()}
    code = 0
    try:
        value = TYPES[kind].decode(data)
    except Exception as e:  # the decoder's error, whatever its kind
        # A DecodeError says where and why (dgtlrift/cddlc#164).
        constraint = getattr(e, "constraint", False)
        report["outcome"] = "constraint-violation" if constraint else "decode-error"
        error = {"message": f"{type(e).__name__}: {e}"}
        for k in ("offset", "path", "found", "expected"):
            if getattr(e, k, None) is not None:
                error[k] = getattr(e, k)
        if getattr(e, "attempts", None):
            error["attempts"] = e.attempts
        report["error"] = error
        code = 1
    else:
        try:
            encoded = value.encode()
        except Exception as e:
            report["outcome"] = "crash"
            report["error"] = {"message": f"encode: {type(e).__name__}: {e}"}
            code = 3
        else:
            report["output"] = encoded.hex()
            if out:
                open(out, "wb").write(encoded)
            report["outcome"] = "ok" if encoded == data else "mismatch"
            if report["outcome"] == "mismatch" and cmd == "roundtrip":
                code = 1
    text = json.dumps(report)
    if report_path:
        open(report_path, "w").write(text)
    else:
        print(text)
    return code


def main(argv):
    if len(argv) < 2 or argv[1] not in ("types", "decode", "roundtrip"):
        print("usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]", file=sys.stderr)
        return 2
    if argv[1] == "types":
        print("\n".join(TYPES))
        return 0
    rest = argv[2:]
    if len(rest) % 2:
        print("refapp: options take a value", file=sys.stderr)
        return 2
    return run(argv[1], dict(zip(rest[::2], rest[1::2])))


if __name__ == "__main__":
    sys.exit(main(sys.argv))"#;

// ── C++ ───────────────────────────────────────────────────────────────────────

fn cpp_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let renames = cddlc_codegen::cpp_reserved_renames(module);
    let mut w = IndentWriter::new(4);
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Reference application (C++): decodes, re-encodes and reports.");
    w.line(&format!("#include \"{}.hpp\"", module.name));
    w.line(CPP_PRELUDE);
    w.line(&format!(
        "using namespace {};",
        cddlc_codegen::cpp_ident(&module.name)
    ));
    w.line(CPP_CODEC);
    w.line("static const std::map<std::string, Codec> TYPES = {");
    w.indent();
    for t in types(module) {
        w.line(&format!(
            "{{{t:?}, &roundtrip<{}>}},",
            renamed(&t, &renames)
        ));
    }
    w.dedent();
    w.line("};");
    w.line(CPP_MAIN);
    w.finish()
}

const CPP_PRELUDE: &str = r#"#include <cstdio>
#include <fstream>
#include <iterator>
#include <map>
#include <new>
#include <string>
#include <vector>
"#;

const CPP_CODEC: &str = r#"
// Recursive members' memory (dgtlrift/cddlc#156).
static void *rf_alloc(void *, std::size_t n) { return ::operator new(n); }
static void rf_release(void *, void *p) { ::operator delete(p); }


static const Callbacks rf_cb = [] {
    Callbacks c{};
    c.alloc = rf_alloc;
    c.release = rf_release;
    return c;
}();

// 0: decoded and encoded; 1: a decode error; 3: an encode failure.
using Codec = int (*)(const std::vector<uint8_t> &, std::vector<uint8_t> &);

// Where and why decoding failed (dgtlrift/cddlc#164).
static DecodeError rf_decode_error;

template <class T>
static int roundtrip(const std::vector<uint8_t> &in, std::vector<uint8_t> &out) {
    T value{};
    if (decode_bytes(in.data(), in.size(), value, rf_cb, nullptr, &rf_decode_error) != 0) return 1;
    out.assign(1 << 20, 0);
    nanocbor_encoder_t enc;
    nanocbor_encoder_init(&enc, out.data(), out.size());
    if (encode(&enc, value) < 0) return 3;
    out.resize(nanocbor_encoded_len(&enc));
    return 0;
}
"#;

const CPP_MAIN: &str = r#"
static std::string hex(const std::vector<uint8_t> &b) {
    static const char *d = "0123456789abcdef";
    std::string s;
    for (uint8_t x : b) { s += d[x >> 4]; s += d[x & 15]; }
    return s;
}

static std::string json_str(const std::string &s) {
    std::string o = "\"";
    for (char c : s) {
        if (c == '"' || c == '\\') { o += '\\'; o += c; }
        else if (static_cast<unsigned char>(c) < 0x20) { char buf[8]; std::snprintf(buf, sizeof buf, "\\u%04x", c); o += buf; }
        else o += c;
    }
    return o + "\"";
}

int main(int argc, char **argv) {
    std::string cmd = argc > 1 ? argv[1] : "";
    if (cmd == "types") {
        for (const auto &t : TYPES) std::printf("%s\n", t.first.c_str());
        return 0;
    }
    if ((cmd != "decode" && cmd != "roundtrip") || argc % 2) {
        std::fprintf(stderr, "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]\n");
        return 2;
    }
    std::map<std::string, std::string> args;
    for (int i = 2; i + 1 < argc; i += 2) args[argv[i]] = argv[i + 1];
    auto codec = TYPES.find(args["--type"]);
    if (codec == TYPES.end() || args["--in"].empty()) {
        std::fprintf(stderr, "refapp: --type <one of `refapp types`> and --in <file> are required\n");
        return 2;
    }
    std::ifstream f(args["--in"], std::ios::binary);
    std::vector<uint8_t> in((std::istreambuf_iterator<char>(f)), std::istreambuf_iterator<char>());
    std::vector<uint8_t> out;
    int rc = codec->second(in, out);
    std::string outcome, error;
    int code = 0;
    if (rc == 1) {
        outcome = rf_decode_error.constraint ? "constraint-violation" : "decode-error";
        error = rf_decode_error.message();
        code = 1;
    }
    else if (rc == 3) { outcome = "crash"; error = "encode failed"; code = 3; }
    else {
        outcome = out == in ? "ok" : "mismatch";
        if (outcome == "mismatch" && cmd == "roundtrip") code = 1;
        if (!args["--out"].empty()) {
            std::ofstream o(args["--out"], std::ios::binary);
            o.write(reinterpret_cast<const char *>(out.data()), static_cast<std::streamsize>(out.size()));
        }
    }
    std::string report = "{\"language\": \"cpp\", \"type\": " + json_str(args["--type"]) +
        ", \"command\": " + json_str(cmd) + ", \"input\": " + json_str(hex(in)) +
        ", \"outcome\": " + json_str(outcome);
    if (rc == 0) report += ", \"output\": " + json_str(hex(out));
    if (!error.empty()) {
        report += ", \"error\": {\"message\": " + json_str(error);
        if (rc == 1) {
            const auto &e = rf_decode_error;
            report += ", \"path\": " + json_str(e.path) + ", \"expected\": " + json_str(e.expected);
            if (e.has_offset) report += ", \"offset\": " + std::to_string(e.offset);
            if (!e.found.empty()) report += ", \"found\": " + json_str(e.found);
            if (!e.attempts.empty()) {
                report += ", \"attempts\": [";
                for (std::size_t i = 0; i < e.attempts.size(); i++) report += (i ? ", " : "") + json_str(e.attempts[i]);
                report += "]";
            }
        }
        report += "}";
    }
    report += "}";
    if (args["--report"].empty()) std::printf("%s\n", report.c_str());
    else { std::ofstream r(args["--report"]); r << report; }
    return code;
}"#;

// ── C# ────────────────────────────────────────────────────────────────────────

fn csharp_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let renames = cddlc_codegen::csharp_reserved_renames(module);
    let ns = to_pascal_case(&module.name);
    let mut w = IndentWriter::new(4);
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        w.line(&l);
    }
    w.line("// Reference application (C#): decodes, re-encodes and reports.");
    w.line("using System.Formats.Cbor;");
    w.line("using System.Text.Json;");
    w.blank();
    w.line("static class RefApp");
    w.line("{");
    w.indent();
    w.line("static byte[] Write(Action<CborWriter> encode) { var w = new CborWriter(); encode(w); return w.Encode(); }");
    w.blank();
    w.line("static readonly Dictionary<string, (Func<byte[], object> Decode, Func<object, byte[]> Encode)> Types = new()");
    w.line("{");
    w.indent();
    for t in types(module) {
        let c = format!("global::{ns}.{}", renamed(&t, &renames));
        w.line(&format!(
            "[{t:?}] = (data => {c}.FromCbor(data), v => Write((({c})v).Encode)),"
        ));
    }
    w.dedent();
    w.line("};");
    w.line(&CSHARP_MAIN.replace(
        "CborDecodeException",
        &format!("global::{ns}.CborDecodeException"),
    ));
    w.dedent();
    w.line("}");
    w.finish()
}

const CSHARP_MAIN: &str = r#"
    static int Main(string[] argv)
    {
        var cmd = argv.Length > 0 ? argv[0] : "";
        if (cmd == "types")
        {
            foreach (var t in Types.Keys) Console.WriteLine(t);
            return 0;
        }
        if ((cmd != "decode" && cmd != "roundtrip") || argv.Length % 2 == 0)
        {
            Console.Error.WriteLine("usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]");
            return 2;
        }
        var args = new Dictionary<string, string>();
        for (int i = 1; i + 1 < argv.Length; i += 2) args[argv[i]] = argv[i + 1];
        if (!args.TryGetValue("--type", out var kind) || !Types.ContainsKey(kind) || !args.TryGetValue("--in", out var path))
        {
            Console.Error.WriteLine("refapp: --type <one of `refapp types`> and --in <file> are required");
            return 2;
        }
        var input = File.ReadAllBytes(path);
        var report = new Dictionary<string, object>
        {
            ["language"] = "csharp", ["type"] = kind, ["command"] = cmd, ["input"] = Convert.ToHexString(input).ToLowerInvariant(),
        };
        int code = 0;
        object? value = null;
        try
        {
            value = Types[kind].Decode(input);
        }
        catch (Exception e)
        {
            // A CborDecodeException says where and why (dgtlrift/cddlc#164).
            var error = new Dictionary<string, object> { ["message"] = $"{e.GetType().Name}: {e.Message}" };
            report["outcome"] = "decode-error";
            if (e is CborDecodeException d)
            {
                if (d.Constraint) report["outcome"] = "constraint-violation";
                error["path"] = d.Path;
                error["expected"] = d.Expected;
                if (d.Offset is int offset) error["offset"] = offset;
                if (d.Found is string found) error["found"] = found;
                if (d.Attempts.Count > 0) error["attempts"] = d.Attempts;
            }
            report["error"] = error;
            code = 1;
        }
        if (value is not null)
        {
            try
            {
                var output = Types[kind].Encode(value);
                report["output"] = Convert.ToHexString(output).ToLowerInvariant();
                var ok = output.AsSpan().SequenceEqual(input);
                report["outcome"] = ok ? "ok" : "mismatch";
                if (!ok && cmd == "roundtrip") code = 1;
                if (args.TryGetValue("--out", out var outPath)) File.WriteAllBytes(outPath, output);
            }
            catch (Exception e)
            {
                report["outcome"] = "crash";
                report["error"] = new Dictionary<string, object> { ["message"] = $"encode: {e.GetType().Name}: {e.Message}" };
                code = 3;
            }
        }
        var text = JsonSerializer.Serialize(report);
        if (args.TryGetValue("--report", out var reportPath)) File.WriteAllText(reportPath, text);
        else Console.WriteLine(text);
        return code;
    }"#;

fn csharp_project(pkg: &str, opts: &CodegenOptions) -> String {
    let header = cddlc_codegen::header_text(opts, cddlc_codegen::CommentStyle::Xml);
    format!(
        r#"{header}<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net8.0</TargetFramework>
    <Nullable>enable</Nullable>
    <ImplicitUsings>enable</ImplicitUsings>
    <IsPackable>false</IsPackable>
    <AssemblyName>refapp</AssemblyName>
  </PropertyGroup>

  <ItemGroup>
    <ProjectReference Include="../src/{pkg}.csproj" />
  </ItemGroup>
</Project>
"#
    )
}
