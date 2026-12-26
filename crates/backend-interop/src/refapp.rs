//! Reference applications (dgtlrift/cddlc#163, #164): a small CLI per
//! language that wraps the generated library for one schema, with the same
//! interface in every language, so any one can check another's bytes.
//!
//! ```text
//! refapp types                                  the CDDL types it knows
//! refapp decode    --type T --in x.cbor [--out y.cbor] [--report r.json]
//! refapp roundtrip --type T --in x.cbor [--out y.cbor] [--report r.json]
//! refapp batch     --type T --in items.hex [--report r.jsonl]
//! ```
//!
//! `batch` reads one item per line, in hex, and writes one report per line
//! (with the item's `index`), so a run of many values is one process
//! (dgtlrift/cddlc#281).
//!
//! `decode` decodes the item and encodes it again; `roundtrip` does the same
//! and fails when the bytes differ. Each writes a report (`docs/interop.md`,
//! `docs/interop-report.schema.json`), to `--report` or standard output, and
//! exits 0 when the outcome is `ok`, 1 on a decode error or a mismatch, 2 on
//! a usage error and 3 on a crash (an encode failure).

use cddlc_codegen::{to_pascal_case, CodegenOptions, GeneratedFile, IndentWriter};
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
            content: cddlc_codegen::black_exempt(&python_app(module, opts)),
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
    w.line(&format!(
        "import {} as lib",
        backend_python::py_module_name(&module.name)
    ));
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
USAGE = ("usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]"
         " | batch --type T --in ITEMS.hex [--report FILE] | fill --values VALUES.py [--type T] [--report FILE]")


def fill(values_path, only, report_path):
    """Values built with the generated classes (`cddlc sample --as python`):
    each encoded, decoded again, and compared with the value it was built as
    (dgtlrift/cddlc#281). One report per value."""
    import importlib.util
    spec = importlib.util.spec_from_file_location("refapp_values", values_path)
    values = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(values)
    lines, code = [], 0
    for kind, made in values.VALUES.items():
        if only and kind != only or kind not in TYPES:
            continue
        for seed, make in made:
            report = {"language": "python", "type": kind, "command": "fill", "seed": seed}
            try:
                value = make()
                encoded = value.encode()
            except Exception as e:
                report["outcome"] = "encode-error"
                report["error"] = {"message": f"{type(e).__name__}: {e}"}
                code = max(code, 3)
                lines.append(json.dumps(report))
                continue
            report["output"] = encoded.hex()
            try:
                back = TYPES[kind].decode(encoded)
            except Exception as e:
                report["outcome"] = "decode-error"
                error = {"message": f"{type(e).__name__}: {e}"}
                for k in ("offset", "path", "found", "expected"):
                    if getattr(e, k, None) is not None:
                        error[k] = getattr(e, k)
                report["error"] = error
                code = max(code, 1)
            else:
                if back == value:
                    report["outcome"] = "ok"
                else:
                    report["outcome"] = "changed"
                    report["error"] = {"message": f"built {value!r}"[:2000], "decoded": f"{back!r}"[:2000]}
                    code = max(code, 1)
            lines.append(json.dumps(report))
    write("\n".join(lines), report_path)
    return code


def one(kind, cmd, data):
    """Decodes one item and encodes it again: (report, exit code, bytes or None)."""
    report = {"language": "python", "type": kind, "command": cmd, "input": data.hex()}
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
        return report, 1, None
    try:
        encoded = value.encode()
    except Exception as e:
        report["outcome"] = "crash"
        report["error"] = {"message": f"encode: {type(e).__name__}: {e}"}
        return report, 3, None
    report["output"] = encoded.hex()
    report["outcome"] = "ok" if encoded == data else "mismatch"
    return report, 1 if report["outcome"] == "mismatch" and cmd == "roundtrip" else 0, encoded


def write(text, report_path):
    if report_path:
        open(report_path, "w").write(text)
    else:
        print(text)


def run(cmd, args):
    kind, path, out, report_path = args.get("--type"), args.get("--in"), args.get("--out"), args.get("--report")
    if cmd == "fill":
        if not args.get("--values"):
            print("refapp: fill needs --values <file from cddlc sample --as python>", file=sys.stderr)
            return 2
        return fill(args["--values"], kind, report_path)
    if kind not in TYPES or path is None:
        print("refapp: --type <one of `refapp types`> and --in <file> are required", file=sys.stderr)
        return 2
    if cmd == "batch":
        # One item per line, in hex; one report per line, with its index
        # (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
        lines, code = [], 0
        for index, line in enumerate(open(path).read().split()):
            report, c, _ = one(kind, "decode", bytes.fromhex(line))
            report["index"] = index
            lines.append(json.dumps(report))
            code = max(code, c)
        write("\n".join(lines), report_path)
        return code
    report, code, encoded = one(kind, cmd, open(path, "rb").read())
    if out and encoded is not None:
        open(out, "wb").write(encoded)
    write(json.dumps(report), report_path)
    return code


def main(argv):
    if len(argv) < 2 or argv[1] not in ("types", "decode", "roundtrip", "batch", "fill"):
        print(USAGE, file=sys.stderr)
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

const CPP_PRELUDE: &str = r#"#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <limits>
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

/// Decodes one item and encodes it again: the report, the exit code, and the
/// bytes written.
static std::string one(Codec codec, const std::string &kind, const std::string &cmd,
                       const std::vector<uint8_t> &in, std::vector<uint8_t> &out, int &code) {
    out.clear();
    int rc = codec(in, out);
    std::string outcome, error;
    code = 0;
    if (rc == 1) {
        outcome = rf_decode_error.constraint ? "constraint-violation" : "decode-error";
        error = rf_decode_error.message();
        code = 1;
    }
    else if (rc == 3) { outcome = "crash"; error = "encode failed"; code = 3; }
    else {
        outcome = out == in ? "ok" : "mismatch";
        if (outcome == "mismatch" && cmd == "roundtrip") code = 1;
    }
    std::string report = "{\"language\": \"cpp\", \"type\": " + json_str(kind) +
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
    return report;
}

/// A value built with the generated types (`cddlc sample --as cpp`): encoded,
/// decoded again and compared with the value it was built as
/// (dgtlrift/cddlc#281). Its report.
template <class T>
static std::string fill_one(const T &value, const char *kind, uint64_t seed) {
    std::string report = "{\"language\": \"cpp\", \"type\": " + json_str(kind) +
        ", \"command\": \"fill\", \"seed\": " + std::to_string(seed);
    std::vector<uint8_t> buf(1 << 20, 0);
    nanocbor_encoder_t enc;
    nanocbor_encoder_init(&enc, buf.data(), buf.size());
    if (encode(&enc, value) < 0) return report + ", \"outcome\": \"encode-error\", \"error\": {\"message\": \"encode failed\"}}";
    buf.resize(nanocbor_encoded_len(&enc));
    report += ", \"output\": " + json_str(hex(buf));
    T back{};
    DecodeError e;
    if (decode_bytes(buf.data(), buf.size(), back, rf_cb, nullptr, &e) != 0)
        return report + ", \"outcome\": \"decode-error\", \"error\": {\"message\": " + json_str(e.message()) +
            ", \"path\": " + json_str(e.path) + ", \"expected\": " + json_str(e.expected) + "}}";
    return report + ", \"outcome\": \"" + (back == value ? "ok" : "changed") + "\"}";
}

#if __has_include("refapp_values.hpp")
#include "refapp_values.hpp"
#define RF_HAVE_VALUES 1
#endif

static std::vector<uint8_t> unhex(const std::string &s) {
    std::vector<uint8_t> b;
    for (std::size_t i = 0; i + 1 < s.size(); i += 2) b.push_back(static_cast<uint8_t>(std::stoi(s.substr(i, 2), nullptr, 16)));
    return b;
}

int main(int argc, char **argv) {
    std::string cmd = argc > 1 ? argv[1] : "";
    if (cmd == "types") {
        for (const auto &t : TYPES) std::printf("%s\n", t.first.c_str());
        return 0;
    }
    if ((cmd != "decode" && cmd != "roundtrip" && cmd != "batch" && cmd != "fill") || argc % 2) {
        std::fprintf(stderr, "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]"
                             " | batch --type T --in ITEMS.hex [--report FILE] | fill [--type T] [--report FILE]\n");
        return 2;
    }
    std::map<std::string, std::string> args;
    for (int i = 2; i + 1 < argc; i += 2) args[argv[i]] = argv[i + 1];
    if (cmd == "fill") {
#ifdef RF_HAVE_VALUES
        // Values compiled in from refapp_values.hpp; one report per value.
        std::string text;
        int code = 0;
        for (auto make : RF_VALUES) {
            std::string r = make();
            if (!args["--type"].empty() && r.find("\"type\": " + json_str(args["--type"]) + ",") == std::string::npos) continue;
            if (r.find("\"outcome\": \"ok\"") == std::string::npos) code = std::max(code, r.find("encode-error") != std::string::npos ? 3 : 1);
            text += (text.empty() ? "" : "\n") + r;
        }
        if (args["--report"].empty()) std::printf("%s\n", text.c_str());
        else { std::ofstream rf(args["--report"]); rf << text; }
        return code;
#else
        std::fprintf(stderr, "refapp: no values: build with a refapp_values.hpp from `cddlc sample --as cpp`\n");
        return 2;
#endif
    }
    auto codec = TYPES.find(args["--type"]);
    if (codec == TYPES.end() || args["--in"].empty()) {
        std::fprintf(stderr, "refapp: --type <one of `refapp types`> and --in <file> are required\n");
        return 2;
    }
    std::string text;
    int code = 0;
    std::vector<uint8_t> out;
    if (cmd == "batch") {
        // One item per line, in hex; one report per line, with its index
        // (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
        std::ifstream f(args["--in"]);
        std::string line;
        std::size_t index = 0;
        while (f >> line) {
            int c = 0;
            std::string r = one(codec->second, args["--type"], "decode", unhex(line), out, c);
            r += ", \"index\": " + std::to_string(index++) + "}";
            text += (text.empty() ? "" : "\n") + r;
            code = std::max(code, c);
        }
    } else {
        std::ifstream f(args["--in"], std::ios::binary);
        std::vector<uint8_t> in((std::istreambuf_iterator<char>(f)), std::istreambuf_iterator<char>());
        text = one(codec->second, args["--type"], cmd, in, out, code) + "}";
        if (code != 1 && code != 3 && !args["--out"].empty()) {
            std::ofstream o(args["--out"], std::ios::binary);
            o.write(reinterpret_cast<const char *>(out.data()), static_cast<std::streamsize>(out.size()));
        }
    }
    if (args["--report"].empty()) std::printf("%s\n", text.c_str());
    else { std::ofstream r(args["--report"]); r << text; }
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
    /// Decodes one item and encodes it again: the report, the exit code, and
    /// the bytes written.
    static Dictionary<string, object> One(string kind, string cmd, byte[] input, out int code, out byte[]? output)
    {
        var report = new Dictionary<string, object>
        {
            ["language"] = "csharp", ["type"] = kind, ["command"] = cmd, ["input"] = Convert.ToHexString(input).ToLowerInvariant(),
        };
        code = 0;
        output = null;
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
            return report;
        }
        try
        {
            output = Types[kind].Encode(value);
            report["output"] = Convert.ToHexString(output).ToLowerInvariant();
            var ok = output.AsSpan().SequenceEqual(input);
            report["outcome"] = ok ? "ok" : "mismatch";
            if (!ok && cmd == "roundtrip") code = 1;
        }
        catch (Exception e)
        {
            report["outcome"] = "crash";
            report["error"] = new Dictionary<string, object> { ["message"] = $"encode: {e.GetType().Name}: {e.Message}" };
            code = 3;
            output = null;
        }
        return report;
    }

    /// Whether two values are the same: by their runtime types and public
    /// properties, through lists, dictionaries, byte arrays and the nested
    /// classes of a choice.
    static bool Same(object? a, object? b)
    {
        if (a is null || b is null) return a is null && b is null;
        if (a.GetType() != b.GetType()) return false;
        if (a is string || a.GetType().IsPrimitive || a is decimal || a is DBNull) return a.Equals(b);
        if (a is byte[] x && b is byte[] y) return x.AsSpan().SequenceEqual(y);
        if (a is System.Collections.IDictionary da && b is System.Collections.IDictionary db)
        {
            if (da.Count != db.Count) return false;
            // Each key is found the usual way, by the key type's equality (a
            // choice's, or a byte string's comparer, dgtlrift/cddlc#287), and
            // its value compared here.
            foreach (System.Collections.DictionaryEntry e in da)
            {
                if (!db.Contains(e.Key) || !Same(e.Value, db[e.Key])) return false;
            }
            return true;
        }
        if (a is System.Collections.IList la && b is System.Collections.IList lb)
        {
            if (la.Count != lb.Count) return false;
            for (int i = 0; i < la.Count; i++) if (!Same(la[i], lb[i])) return false;
            return true;
        }
        foreach (var p in a.GetType().GetProperties(System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.Instance))
        {
            if (p.GetIndexParameters().Length > 0) continue;
            if (!Same(p.GetValue(a), p.GetValue(b))) return false;
        }
        return true;
    }

    /// Values built with the generated classes (`cddlc sample --as csharp`,
    /// compiled in as RefAppValues): each encoded, decoded again and compared
    /// with the value it was built as (dgtlrift/cddlc#281).
    static int Fill(string? only, out string text)
    {
        var holder = typeof(RefApp).Assembly.GetType("RefAppValues");
        var field = holder?.GetField("All");
        if (field?.GetValue(null) is not System.Collections.IEnumerable all)
        {
            text = "";
            Console.Error.WriteLine("refapp: no values: build with a RefAppValues.cs from `cddlc sample --as csharp`");
            return 2;
        }
        var lines = new List<string>();
        int code = 0;
        foreach (var item in all)
        {
            var (kind, seed, make) = ((string, ulong, Func<object>))item;
            if ((only is not null && kind != only) || !Types.ContainsKey(kind)) continue;
            var report = new Dictionary<string, object> { ["language"] = "csharp", ["type"] = kind, ["command"] = "fill", ["seed"] = seed };
            byte[] encoded;
            object value;
            try
            {
                value = make();
                encoded = Types[kind].Encode(value);
            }
            catch (Exception e)
            {
                report["outcome"] = "encode-error";
                report["error"] = new Dictionary<string, object> { ["message"] = $"{e.GetType().Name}: {e.Message}" };
                code = Math.Max(code, 3);
                lines.Add(JsonSerializer.Serialize(report));
                continue;
            }
            report["output"] = Convert.ToHexString(encoded).ToLowerInvariant();
            try
            {
                var back = Types[kind].Decode(encoded);
                report["outcome"] = Same(value, back) ? "ok" : "changed";
                if ((string)report["outcome"] == "changed") code = Math.Max(code, 1);
            }
            catch (Exception e)
            {
                report["outcome"] = "decode-error";
                var error = new Dictionary<string, object> { ["message"] = $"{e.GetType().Name}: {e.Message}" };
                if (e is CborDecodeException d)
                {
                    error["path"] = d.Path;
                    error["expected"] = d.Expected;
                    if (d.Offset is int offset) error["offset"] = offset;
                    if (d.Found is string found) error["found"] = found;
                }
                report["error"] = error;
                code = Math.Max(code, 1);
            }
            lines.Add(JsonSerializer.Serialize(report));
        }
        text = string.Join("\n", lines);
        return code;
    }

    static int Main(string[] argv)
    {
        var cmd = argv.Length > 0 ? argv[0] : "";
        if (cmd == "types")
        {
            foreach (var t in Types.Keys) Console.WriteLine(t);
            return 0;
        }
        if ((cmd != "decode" && cmd != "roundtrip" && cmd != "batch" && cmd != "fill") || argv.Length % 2 == 0)
        {
            Console.Error.WriteLine("usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]"
                                    + " | batch --type T --in ITEMS.hex [--report FILE] | fill [--type T] [--report FILE]");
            return 2;
        }
        var args = new Dictionary<string, string>();
        for (int i = 1; i + 1 < argv.Length; i += 2) args[argv[i]] = argv[i + 1];
        if (cmd == "fill")
        {
            var rc = Fill(args.GetValueOrDefault("--type"), out var filled);
            if (rc == 2) return 2;
            if (args.TryGetValue("--report", out var fillReport)) File.WriteAllText(fillReport, filled);
            else Console.WriteLine(filled);
            return rc;
        }
        if (!args.TryGetValue("--type", out var kind) || !Types.ContainsKey(kind) || !args.TryGetValue("--in", out var path))
        {
            Console.Error.WriteLine("refapp: --type <one of `refapp types`> and --in <file> are required");
            return 2;
        }
        string text;
        int code = 0;
        if (cmd == "batch")
        {
            // One item per line, in hex; one report per line, with its index
            // (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
            var lines = new List<string>();
            var items = File.ReadAllText(path).Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
            for (int index = 0; index < items.Length; index++)
            {
                var report = One(kind, "decode", Convert.FromHexString(items[index]), out var c, out _);
                report["index"] = index;
                lines.Add(JsonSerializer.Serialize(report));
                code = Math.Max(code, c);
            }
            text = string.Join("\n", lines);
        }
        else
        {
            var report = One(kind, cmd, File.ReadAllBytes(path), out code, out var output);
            if (output is not null && args.TryGetValue("--out", out var outPath)) File.WriteAllBytes(outPath, output);
            text = JsonSerializer.Serialize(report);
        }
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
    <!-- Runs on a newer .NET when 8.0 isn't installed (an SDK 9 or 10 alone). -->
    <RollForward>Major</RollForward>
  </PropertyGroup>

  <ItemGroup>
    <ProjectReference Include="../src/{pkg}.csproj" />
  </ItemGroup>
</Project>
"#
    )
}

// ── PHP ───────────────────────────────────────────────────────────────────────

/// The PHP application: `<dir>/php/refapp.php`, run from the generated
/// package's directory (it loads `vendor/autoload.php` beside it; `composer
/// dump-autoload` makes one without fetching anything).
pub fn php_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/php/refapp.php"),
        content: php_app(module, opts),
    }
}

fn php_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let ns = backend_php::php_namespace(&module.name, opts.namespace.as_deref());
    let classes = backend_php::class_names(module);
    let mut s = String::from("#!/usr/bin/env php\n<?php\n\n");
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "// Reference application (PHP): decodes, re-encodes and reports (docs/interop.md).\n\n",
    );
    s.push_str("declare(strict_types=1);\n\n");
    s.push_str(&format!("namespace {ns}\\RefApp;\n\n"));
    s.push_str(&format!("use {ns}\\Runtime as Rt;\n\n"));
    s.push_str("require __DIR__ . '/vendor/autoload.php';\n\n");
    s.push_str("const TYPES = [\n");
    for t in types(module) {
        if let Some(c) = classes.get(&t) {
            s.push_str(&format!(
                "    {} => \\{ns}\\{c}::class,\n",
                backend_php::php_str(&t)
            ));
        }
    }
    s.push_str("];\n");
    s.push_str(PHP_MAIN);
    s
}

const PHP_MAIN: &str = r#"
const USAGE = 'usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]'
    . ' | batch --type T --in ITEMS.hex [--report FILE] | fill --values VALUES.php [--type T] [--report FILE]';

function json(array $r): string
{
    return json_encode($r, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_INVALID_UTF8_SUBSTITUTE);
}

/** The report's `error`: the message, and for a decode error where and why (dgtlrift/cddlc#164). */
function error_of(\Throwable $e, string $prefix = ''): array
{
    $error = ['message' => $prefix . (new \ReflectionClass($e))->getShortName() . ': ' . $e->getMessage()];
    if ($e instanceof Rt\CddlException) {
        $error['path'] = $e->path;
        foreach (['offset', 'found', 'expected'] as $k) {
            if ($e->$k !== null) {
                $error[$k] = $e->$k;
            }
        }
        if ($e->attempts) {
            $error['attempts'] = $e->attempts;
        }
    }
    return $error;
}

/** Decodes one item and encodes it again: [report, exit code, bytes or null]. */
function one(string $kind, string $cmd, string $data): array
{
    $class = TYPES[$kind];
    $report = ['language' => 'php', 'type' => $kind, 'command' => $cmd, 'input' => bin2hex($data)];
    try {
        $value = $class::decode($data);
    } catch (\Throwable $e) {
        $constraint = $e instanceof Rt\CddlException && $e->constraint;
        $report['outcome'] = $constraint ? 'constraint-violation' : 'decode-error';
        $report['error'] = error_of($e);
        return [$report, 1, null];
    }
    try {
        $encoded = $class::encode($value);
    } catch (\Throwable $e) {
        $report['outcome'] = 'crash';
        $report['error'] = error_of($e, 'encode: ');
        return [$report, 3, null];
    }
    $report['output'] = bin2hex($encoded);
    $report['outcome'] = $encoded === $data ? 'ok' : 'mismatch';
    return [$report, $report['outcome'] === 'mismatch' && $cmd === 'roundtrip' ? 1 : 0, $encoded];
}

/**
 * Whether two values are the same: classes and their public properties,
 * arrays by key, floats by their bits, items by their encoding with maps in
 * key order.
 */
function same(mixed $a, mixed $b): bool
{
    if ($a instanceof Rt\Item || $b instanceof Rt\Item) {
        return $a instanceof Rt\Item && $b instanceof Rt\Item
            && Rt\R::encode(Rt\R::canonical($a)) === Rt\R::encode(Rt\R::canonical($b));
    }
    if (is_float($a) && is_float($b)) {
        return pack('E', $a) === pack('E', $b) || (is_nan($a) && is_nan($b));
    }
    if (is_object($a) && is_object($b)) {
        if ($a::class !== $b::class) {
            return false;
        }
        if ($a instanceof \UnitEnum) {
            return $a === $b;
        }
        return same(get_object_vars($a), get_object_vars($b));
    }
    if (is_array($a) && is_array($b)) {
        if (count($a) !== count($b)) {
            return false;
        }
        foreach ($a as $k => $x) {
            if (!array_key_exists($k, $b) || !same($x, $b[$k])) {
                return false;
            }
        }
        return true;
    }
    return $a === $b;
}

/**
 * Values built with the generated classes (`cddlc sample --as php`): each
 * encoded, decoded again, and compared with the value it was built as
 * (dgtlrift/cddlc#281). One report per value.
 */
function fill(string $valuesPath, ?string $only, ?string $reportPath): int
{
    $values = require $valuesPath;
    $lines = [];
    $code = 0;
    foreach ($values as $kind => $made) {
        if (($only !== null && $kind !== $only) || !isset(TYPES[$kind])) {
            continue;
        }
        $class = TYPES[$kind];
        foreach ($made as [$seed, $make]) {
            $report = ['language' => 'php', 'type' => $kind, 'command' => 'fill', 'seed' => $seed];
            try {
                $value = $make();
                $encoded = $class::encode($value);
            } catch (\Throwable $e) {
                $report['outcome'] = 'encode-error';
                $report['error'] = error_of($e);
                $code = max($code, 3);
                $lines[] = json($report);
                continue;
            }
            $report['output'] = bin2hex($encoded);
            try {
                $back = $class::decode($encoded);
            } catch (\Throwable $e) {
                $report['outcome'] = 'decode-error';
                $report['error'] = error_of($e);
                $code = max($code, 1);
                $lines[] = json($report);
                continue;
            }
            if (same($value, $back)) {
                $report['outcome'] = 'ok';
            } else {
                $report['outcome'] = 'changed';
                $report['error'] = [
                    'message' => substr('built ' . var_export($value, true), 0, 2000),
                    'decoded' => substr(var_export($back, true), 0, 2000),
                ];
                $code = max($code, 1);
            }
            $lines[] = json($report);
        }
    }
    write(implode("\n", $lines), $reportPath);
    return $code;
}

function write(string $text, ?string $reportPath): void
{
    if ($reportPath !== null) {
        file_put_contents($reportPath, $text);
    } else {
        echo $text, "\n";
    }
}

function run(string $cmd, array $args): int
{
    $kind = $args['--type'] ?? null;
    $path = $args['--in'] ?? null;
    $reportPath = $args['--report'] ?? null;
    if ($cmd === 'fill') {
        if (!isset($args['--values'])) {
            fwrite(STDERR, "refapp: fill needs --values <file from cddlc sample --as php>\n");
            return 2;
        }
        return fill($args['--values'], $kind, $reportPath);
    }
    if ($kind === null || !isset(TYPES[$kind]) || $path === null) {
        fwrite(STDERR, "refapp: --type <one of `refapp types`> and --in <file> are required\n");
        return 2;
    }
    if ($cmd === 'batch') {
        // One item per line, in hex; one report per line, with its index
        // (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
        $lines = [];
        $code = 0;
        $items = preg_split('/\s+/', trim((string) file_get_contents($path)), -1, PREG_SPLIT_NO_EMPTY);
        foreach ($items as $index => $line) {
            [$report, $c] = one($kind, 'decode', (string) hex2bin($line));
            $report['index'] = $index;
            $lines[] = json($report);
            $code = max($code, $c);
        }
        write(implode("\n", $lines), $reportPath);
        return $code;
    }
    [$report, $code, $encoded] = one($kind, $cmd, (string) file_get_contents($path));
    if (isset($args['--out']) && $encoded !== null) {
        file_put_contents($args['--out'], $encoded);
    }
    write(json($report), $reportPath);
    return $code;
}

function main(array $argv): int
{
    if (count($argv) < 2 || !in_array($argv[1], ['types', 'decode', 'roundtrip', 'batch', 'fill'], true)) {
        fwrite(STDERR, USAGE . "\n");
        return 2;
    }
    if ($argv[1] === 'types') {
        echo implode("\n", array_keys(TYPES)), "\n";
        return 0;
    }
    $rest = array_slice($argv, 2);
    if (count($rest) % 2 !== 0) {
        fwrite(STDERR, "refapp: options take a value\n");
        return 2;
    }
    $args = [];
    for ($i = 0; $i < count($rest); $i += 2) {
        $args[$rest[$i]] = $rest[$i + 1];
    }
    return run($argv[1], $args);
}

exit(main($argv));
"#;

// ── Swift ─────────────────────────────────────────────────────────────────────

/// The Swift application: `<dir>/swift/refapp/main.swift`, an executable
/// target to put in the generated package (`Sources/refapp/`), which it
/// imports (dgtlrift/cddlc#173).
pub fn swift_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/swift/refapp/main.swift"),
        content: swift_app(module, opts),
    }
}

fn swift_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let target = backend_swift::swift_module(&module.name, opts.namespace.as_deref());
    let names = backend_swift::qualified_names(module, &target);
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "\n// Reference application (Swift): decodes, re-encodes and reports (docs/interop.md).\n\n",
    );
    s.push_str(&format!("import Foundation\nimport {target}\n\n"));
    s.push_str("/// The types, by CDDL name.\nlet typeNames: [String] = [\n");
    let types: Vec<String> = types(module)
        .into_iter()
        .filter(|t| names.contains_key(t))
        .collect();
    for t in &types {
        s.push_str(&format!("    {},\n", backend_swift::swift_str(t)));
    }
    s.push_str("]\n\n");
    s.push_str("/// A type's decoder and encoder, by CDDL name.\nfunc codec(_ name: String) -> Codec? {\n    switch name {\n");
    for t in &types {
        let (value, codec) = &names[t];
        s.push_str(&format!(
            "    case {}: return Codec(decode: {{ try {codec}.decode($0) }}, encode: {{ try {codec}.encode($0 as! {value}) }})\n",
            backend_swift::swift_str(t)
        ));
    }
    s.push_str("    default: return nil\n    }\n}\n");
    s.push_str(SWIFT_MAIN);
    s
}

const SWIFT_MAIN: &str = r#"
struct Codec {
    let decode: ([UInt8]) throws -> Any
    let encode: (Any) throws -> [UInt8]
}

let usage = "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]"
    + " | batch --type T --in ITEMS.hex [--report FILE]"

/// A report's value: text, a number, a list of text, or an object.
indirect enum J {
    case s(String)
    case n(Int)
    case a([String])
    case o([(String, J)])

    var text: String {
        switch self {
        case let .s(x): return quote(x)
        case let .n(x): return String(x)
        case let .a(xs): return "[" + xs.map(quote).joined(separator: ",") + "]"
        case let .o(kv): return "{" + kv.map { quote($0.0) + ":" + $0.1.text }.joined(separator: ",") + "}"
        }
    }
}

func quote(_ s: String) -> String {
    var out = "\""
    for u in s.unicodeScalars {
        switch u {
        case "\"": out += "\\\""
        case "\\": out += "\\\\"
        case "\n": out += "\\n"
        case "\r": out += "\\r"
        case "\t": out += "\\t"
        default:
            if u.value < 0x20 {
                out += String(format: "\\u%04x", u.value)
            } else {
                out.unicodeScalars.append(u)
            }
        }
    }
    return out + "\""
}

func hex(_ b: [UInt8]) -> String {
    b.map { String(format: "%02x", $0) }.joined()
}

func unhex(_ s: Substring) -> [UInt8] {
    let h = Array(s.utf8).map { $0 <= 57 ? $0 &- 48 : ($0 | 0x20) &- 87 }
    return stride(from: 0, to: h.count - 1, by: 2).map { h[$0] << 4 | h[$0 + 1] }
}

/// The report's `error`: the message, and for a decode error where and why.
func errorOf(_ e: Error, _ prefix: String = "") -> J {
    guard let e = e as? CddlError else {
        return .o([("message", .s(prefix + "\(type(of: e)): \(e)"))])
    }
    var kv: [(String, J)] = [("message", .s(prefix + "CddlError: " + e.message)), ("path", .s(e.path))]
    if let o = e.offset { kv.append(("offset", .n(o))) }
    if let f = e.found { kv.append(("found", .s(f))) }
    if let x = e.expected { kv.append(("expected", .s(x))) }
    if !e.attempts.isEmpty { kv.append(("attempts", .a(e.attempts))) }
    return .o(kv)
}

/// Decodes one item and encodes it again: the report, the exit code, and the bytes.
func one(_ kind: String, _ c: Codec, _ cmd: String, _ data: [UInt8]) -> ([(String, J)], Int32, [UInt8]?) {
    var report: [(String, J)] = [
        ("language", .s("swift")), ("type", .s(kind)), ("command", .s(cmd)), ("input", .s(hex(data))),
    ]
    let value: Any
    do {
        value = try c.decode(data)
    } catch {
        let constraint = (error as? CddlError)?.constraint ?? false
        report.append(("outcome", .s(constraint ? "constraint-violation" : "decode-error")))
        report.append(("error", errorOf(error)))
        return (report, 1, nil)
    }
    let encoded: [UInt8]
    do {
        encoded = try c.encode(value)
    } catch {
        report.append(("outcome", .s("crash")))
        report.append(("error", errorOf(error, "encode: ")))
        return (report, 3, nil)
    }
    let outcome = encoded == data ? "ok" : "mismatch"
    report.append(("output", .s(hex(encoded))))
    report.append(("outcome", .s(outcome)))
    return (report, outcome == "mismatch" && cmd == "roundtrip" ? 1 : 0, encoded)
}

func write(_ text: String, _ path: String?) {
    if let path = path {
        FileManager.default.createFile(atPath: path, contents: Data(text.utf8))
    } else {
        print(text)
    }
}

func fail(_ msg: String) -> Never {
    FileHandle.standardError.write(Data((msg + "\n").utf8))
    exit(2)
}

func run() -> Int32 {
    let argv = CommandLine.arguments
    let commands = ["types", "decode", "roundtrip", "batch"]
    guard argv.count >= 2, commands.contains(argv[1]) else { fail(usage) }
    let cmd = argv[1]
    if cmd == "types" {
        print(typeNames.joined(separator: "\n"))
        return 0
    }
    let rest = Array(argv.dropFirst(2))
    guard rest.count % 2 == 0 else { fail("refapp: options take a value") }
    var args: [String: String] = [:]
    for i in stride(from: 0, to: rest.count, by: 2) {
        args[rest[i]] = rest[i + 1]
    }
    guard let kind = args["--type"], let c = codec(kind), let path = args["--in"] else {
        fail("refapp: --type <one of `refapp types`> and --in <file> are required")
    }
    guard let data = FileManager.default.contents(atPath: path) else { fail("refapp: can't read " + path) }
    if cmd == "batch" {
        // One item per line, in hex; one report per line, with its index.
        // Exit: the worst of the items' codes.
        var lines: [String] = []
        var code: Int32 = 0
        let items = String(decoding: data, as: UTF8.self).split(whereSeparator: { $0.isWhitespace })
        for (index, line) in items.enumerated() {
            let r = one(kind, c, "decode", unhex(line))
            lines.append(J.o(r.0 + [("index", .n(index))]).text)
            code = max(code, r.1)
        }
        write(lines.joined(separator: "\n"), args["--report"])
        return code
    }
    let (report, code, encoded) = one(kind, c, cmd, [UInt8](data))
    if let out = args["--out"], let encoded = encoded {
        FileManager.default.createFile(atPath: out, contents: Data(encoded))
    }
    write(J.o(report).text, args["--report"])
    return code
}

exit(run())
"#;

// ── Go ────────────────────────────────────────────────────────────────────────

/// The Go application: `<dir>/go/refapp/main.go`, a `main` package to put in
/// the generated module (`cmd/refapp/`), which it imports.
pub fn go_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/go/refapp/main.go"),
        content: go_app(module, opts),
    }
}

fn go_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "\n// Reference application (Go): decodes, re-encodes and reports (docs/interop.md).\n",
    );
    s.push_str("// Put it in the generated module as cmd/refapp/main.go: go build ./cmd/refapp\n");
    s.push_str("package main\n\n");
    s.push_str(&format!(
        "import (\n\t\"bytes\"\n\t\"encoding/hex\"\n\t\"encoding/json\"\n\t\"errors\"\n\t\"fmt\"\n\t\"os\"\n\t\"strings\"\n\n\tlib \"{}-cbor\"\n)\n\n",
        module.name
    ));
    s.push_str("// The types, by CDDL name: decode bytes to a value, and encode it again.\n");
    s.push_str("var types = map[string]codec{\n");
    for t in types(module) {
        let ty = backend_go::go_type_name(&t);
        s.push_str(&format!(
            "\t{t:?}: {{\n\t\tdecode: func(b []byte) (any, error) {{ v, err := lib.Decode{ty}(b); return v, err }},\n\t\tencode: func(v any) ([]byte, error) {{ return v.(lib.{ty}).Encode() }},\n\t}},\n"
        ));
    }
    s.push_str("}\n\nvar order = []string{\n");
    for t in types(module) {
        s.push_str(&format!("\t{t:?},\n"));
    }
    s.push_str("}\n");
    s.push_str(GO_MAIN);
    s
}

const GO_MAIN: &str = r#"
type codec struct {
	decode func([]byte) (any, error)
	encode func(any) ([]byte, error)
}

const usage = "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE] | batch --type T --in ITEMS.hex [--report FILE]"

func jsonText(r map[string]any) string {
	var b bytes.Buffer
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	_ = enc.Encode(r)
	return strings.TrimRight(b.String(), "\n")
}

// call runs f, turning a panic into an error.
func call[T any](f func() (T, error)) (v T, err error) {
	defer func() {
		if p := recover(); p != nil {
			err = fmt.Errorf("panic: %v", p)
		}
	}()
	return f()
}

// one decodes one item and encodes it again: the report, the exit code, and the bytes.
func one(kind, cmd string, data []byte) (map[string]any, int, []byte) {
	c := types[kind]
	report := map[string]any{"language": "go", "type": kind, "command": cmd, "input": hex.EncodeToString(data)}
	value, err := call(func() (any, error) { return c.decode(data) })
	if err != nil {
		report["outcome"] = "decode-error"
		e := map[string]any{"message": "DecodeError: " + err.Error()}
		// A DecodeError says where and why (dgtlrift/cddlc#164).
		var de *lib.DecodeError
		if errors.As(err, &de) {
			if de.Constraint {
				report["outcome"] = "constraint-violation"
			}
			e["path"], e["expected"] = de.Path, de.Expected
			if de.Found != "" {
				e["found"] = de.Found
			}
			if de.HasOffset {
				e["offset"] = de.Offset
			}
			if len(de.Attempts) > 0 {
				e["attempts"] = de.Attempts
			}
		}
		report["error"] = e
		return report, 1, nil
	}
	encoded, err := call(func() ([]byte, error) { return c.encode(value) })
	if err != nil {
		report["outcome"] = "crash"
		report["error"] = map[string]any{"message": "encode: " + err.Error()}
		return report, 3, nil
	}
	report["output"] = hex.EncodeToString(encoded)
	code := 0
	if bytes.Equal(encoded, data) {
		report["outcome"] = "ok"
	} else {
		report["outcome"] = "mismatch"
		if cmd == "roundtrip" {
			code = 1
		}
	}
	return report, code, encoded
}

func write(text string, reportPath string) {
	if reportPath != "" {
		_ = os.WriteFile(reportPath, []byte(text), 0o644)
	} else {
		fmt.Println(text)
	}
}

func run(cmd string, args map[string]string) int {
	kind, path, reportPath := args["--type"], args["--in"], args["--report"]
	if _, ok := types[kind]; !ok || path == "" {
		fmt.Fprintln(os.Stderr, "refapp: --type <one of `refapp types`> and --in <file> are required")
		return 2
	}
	data, err := os.ReadFile(path)
	if err != nil {
		fmt.Fprintln(os.Stderr, "refapp:", err)
		return 2
	}
	if cmd == "batch" {
		// One item per line, in hex; one report per line, with its index
		// (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
		var lines []string
		code := 0
		for i, line := range strings.Fields(string(data)) {
			item, err := hex.DecodeString(line)
			if err != nil {
				fmt.Fprintln(os.Stderr, "refapp: line", i, "isn't hex")
				return 2
			}
			report, c, _ := one(kind, "decode", item)
			report["index"] = i
			lines = append(lines, jsonText(report))
			if c > code {
				code = c
			}
		}
		write(strings.Join(lines, "\n"), reportPath)
		return code
	}
	report, code, encoded := one(kind, cmd, data)
	if out := args["--out"]; out != "" && encoded != nil {
		_ = os.WriteFile(out, encoded, 0o644)
	}
	write(jsonText(report), reportPath)
	return code
}

func main() {
	argv := os.Args
	if len(argv) < 2 || !strings.Contains(" types decode roundtrip batch ", " "+argv[1]+" ") {
		fmt.Fprintln(os.Stderr, usage)
		os.Exit(2)
	}
	if argv[1] == "types" {
		fmt.Println(strings.Join(order, "\n"))
		return
	}
	rest := argv[2:]
	if len(rest)%2 != 0 {
		fmt.Fprintln(os.Stderr, "refapp: options take a value")
		os.Exit(2)
	}
	args := map[string]string{}
	for i := 0; i < len(rest); i += 2 {
		args[rest[i]] = rest[i+1]
	}
	os.Exit(run(argv[1], args))
}
"#;

// ── C ─────────────────────────────────────────────────────────────────────────

/// The C application: `<dir>/c/refapp.c`, built with the generated library
/// (`add_executable(refapp test/refapp.c)` beside its test) (dgtlrift/cddlc#164).
pub fn c_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/c/refapp.c"),
        content: c_app(module, opts),
    }
}

fn c_app(module: &IrModule, opts: &CodegenOptions) -> String {
    // C renames a rule named like a C library type (#154).
    let renames = cddlc_codegen::c_reserved_renames(module);
    let pfx = cddlc_codegen::to_snake_case(&module.name);
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::CBlock) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "\n/* Reference application (C): decodes, re-encodes and reports (docs/interop.md). */\n",
    );
    s.push_str(&format!("#include \"{}.h\"\n", module.name));
    s.push_str(C_PRELUDE.replace("PFX", &pfx).as_str());
    s.push_str("\n/* Decodes one item of `kind`, all of buf, and encodes it again into out. */\n");
    s.push_str("static int one_codec(const char *kind, const uint8_t *buf, size_t len, uint8_t *out, size_t cap, size_t *out_len, int *encode_failed) {\n");
    s.push_str("    nanocbor_value_t dec;\n    nanocbor_encoder_t enc;\n    int rc;\n");
    s.push_str("    nanocbor_decoder_init(&dec, buf, len);\n    *encode_failed = 0;\n");
    for name in module.types.keys() {
        let c = cddlc_codegen::to_snake_case(renames.get(name).map(|s| s.as_str()).unwrap_or(name));
        s.push_str(&format!(
            "    if (strcmp(kind, {name:?}) == 0) {{\n        {c}_t *v = calloc(1, sizeof *v);\n        if (!v) return -2;\n        rc = {pfx}_{c}_decode(&dec, v, &app_cb, NULL);\n        if (rc == 0 && dec.cur != buf + len) rc = trailing(dec.cur);\n        if (rc == 0) {{\n            nanocbor_encoder_init(&enc, out, cap);\n            if ({pfx}_{c}_encode(&enc, v) < 0 || nanocbor_encoded_len(&enc) > cap) *encode_failed = 1;\n            *out_len = nanocbor_encoded_len(&enc);\n        }}\n        free(v); /* a recursive member's memory too, at exit */\n        return rc;\n    }}\n"
        ));
    }
    s.push_str("    return -2;\n}\n\nstatic const char *ORDER[] = {\n");
    for t in types(module) {
        s.push_str(&format!("    {t:?},\n"));
    }
    s.push_str("    NULL,\n};\n");
    s.push_str(&C_MAIN.replace("PFX", &pfx));
    s
}

const C_PRELUDE: &str = r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void *app_alloc(void *ctx, size_t size) { (void)ctx; return calloc(1, size); }
static void app_release(void *ctx, void *ptr) { (void)ctx; free(ptr); }
static const PFX_callbacks_t app_cb = { .alloc = app_alloc, .release = app_release };

/* Bytes left after the item: an error there. */
static const uint8_t *trailing_at;
static int trailing(const uint8_t *at) { trailing_at = at; return -3; }
"#;

const C_MAIN: &str = r#"
static void hex(const uint8_t *b, size_t n, char *out) {
    size_t i;
    for (i = 0; i < n; i++) sprintf(out + 2 * i, "%02x", b[i]);
    out[2 * n] = 0;
}

static void json_str(FILE *f, const char *s) {
    fputc('"', f);
    for (; *s; s++) {
        unsigned char c = (unsigned char)*s;
        if (c == '"' || c == '\\') fprintf(f, "\\%c", c);
        else if (c == '\n') fputs("\\n", f);
        else if (c == '\r') fputs("\\r", f);
        else if (c == '\t') fputs("\\t", f);
        else if (c < 0x20) fprintf(f, "\\u%04x", c);
        else fputc(c, f);
    }
    fputc('"', f);
}

/* One decode and re-encode, reported as one line of JSON; the exit code. */
static int one(FILE *f, const char *kind, const char *cmd, const uint8_t *buf, size_t len, long index, const char *out_path) {
    static uint8_t out[1 << 20];
    size_t out_len = 0;
    int encode_failed, rc, code;
    char *h = malloc(2 * (len > sizeof out ? len : sizeof out) + 1);
    PFX_decode_error_reset();
    rc = one_codec(kind, buf, len, out, sizeof out, &out_len, &encode_failed);
    fprintf(f, "{\"language\":\"c\",\"type\":");
    json_str(f, kind);
    fprintf(f, ",\"command\":");
    json_str(f, cmd);
    hex(buf, len, h);
    fprintf(f, ",\"input\":\"%s\"", h);
    if (rc == -3) {
        fprintf(f, ",\"outcome\":\"decode-error\",\"error\":{\"message\":\"bytes after the item\",\"path\":\"$\",\"expected\":\"the end of the input\",\"offset\":%lu}", (unsigned long)(trailing_at - buf));
        code = 1;
    } else if (rc != 0) {
        /* A decode error says where and why (dgtlrift/cddlc#164). */
        PFX_decode_error_t e;
        char msg[600];
        PFX_decode_error(buf, len, &e);
        snprintf(msg, sizeof msg, "DecodeError: %s: expected %s%s%s", e.path, e.expected, e.found[0] ? ", found " : "", e.found);
        fprintf(f, ",\"outcome\":\"%s\",\"error\":{\"message\":", e.constraint ? "constraint-violation" : "decode-error");
        json_str(f, msg);
        fprintf(f, ",\"path\":");
        json_str(f, e.path);
        fprintf(f, ",\"expected\":");
        json_str(f, e.expected);
        if (e.found[0]) {
            fprintf(f, ",\"found\":");
            json_str(f, e.found);
        }
        if (e.has_offset) fprintf(f, ",\"offset\":%lu", (unsigned long)e.offset);
        fputc('}', f);
        code = 1;
    } else if (encode_failed) {
        fprintf(f, ",\"outcome\":\"crash\",\"error\":{\"message\":\"encode failed\"}");
        code = 3;
    } else {
        int same = out_len == len && memcmp(out, buf, len) == 0;
        hex(out, out_len, h);
        fprintf(f, ",\"outcome\":\"%s\",\"output\":\"%s\"", same ? "ok" : "mismatch", h);
        code = !same && strcmp(cmd, "roundtrip") == 0 ? 1 : 0;
        if (out_path) {
            FILE *o = fopen(out_path, "wb");
            if (o) {
                fwrite(out, 1, out_len, o);
                fclose(o);
            }
        }
    }
    if (index >= 0) fprintf(f, ",\"index\":%ld", index);
    fputs("}\n", f);
    free(h);
    return code;
}

static uint8_t *read_file(const char *path, size_t *len) {
    FILE *f = fopen(path, "rb");
    uint8_t *b;
    long n;
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    n = ftell(f);
    fseek(f, 0, SEEK_SET);
    b = malloc(n > 0 ? (size_t)n : 1);
    *len = fread(b, 1, (size_t)n, f);
    fclose(f);
    return b;
}

static const char *USAGE = "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE] | batch --type T --in ITEMS.hex [--report FILE]";

int main(int argc, char **argv) {
    const char *kind = NULL, *in = NULL, *out = NULL, *report = NULL, *cmd;
    FILE *f = stdout;
    uint8_t *data;
    size_t len;
    int i, known = 0, code = 0;
    if (argc < 2 || (strcmp(argv[1], "types") && strcmp(argv[1], "decode") && strcmp(argv[1], "roundtrip") && strcmp(argv[1], "batch"))) {
        fprintf(stderr, "%s\n", USAGE);
        return 2;
    }
    cmd = argv[1];
    if (strcmp(cmd, "types") == 0) {
        for (i = 0; ORDER[i]; i++) printf("%s\n", ORDER[i]);
        return 0;
    }
    if ((argc - 2) % 2 != 0) {
        fprintf(stderr, "refapp: options take a value\n");
        return 2;
    }
    for (i = 2; i + 1 < argc; i += 2) {
        if (strcmp(argv[i], "--type") == 0) kind = argv[i + 1];
        else if (strcmp(argv[i], "--in") == 0) in = argv[i + 1];
        else if (strcmp(argv[i], "--out") == 0) out = argv[i + 1];
        else if (strcmp(argv[i], "--report") == 0) report = argv[i + 1];
    }
    for (i = 0; kind && ORDER[i]; i++) known |= strcmp(ORDER[i], kind) == 0;
    if (!known || !in || !(data = read_file(in, &len))) {
        fprintf(stderr, "refapp: --type <one of `refapp types`> and --in <file> are required\n");
        return 2;
    }
    if (report && !(f = fopen(report, "w"))) return 2;
    if (strcmp(cmd, "batch") == 0) {
        /* One item per line, in hex; one report per line, with its index
         * (dgtlrift/cddlc#281). Exit: the worst of the items' codes. */
        char *text = malloc(len + 1), *line, *save = NULL;
        long n = 0;
        memcpy(text, data, len);
        text[len] = 0;
        for (line = strtok_r(text, " \t\r\n", &save); line; line = strtok_r(NULL, " \t\r\n", &save), n++) {
            size_t k, m = strlen(line) / 2;
            uint8_t *item = malloc(m ? m : 1);
            for (k = 0; k < m; k++) {
                unsigned v;
                if (sscanf(line + 2 * k, "%2x", &v) != 1) {
                    fprintf(stderr, "refapp: line %ld isn't hex\n", n);
                    return 2;
                }
                item[k] = (uint8_t)v;
            }
            i = one(f, kind, "decode", item, m, n, NULL);
            if (i > code) code = i;
            free(item);
        }
        free(text);
    } else {
        code = one(f, kind, cmd, data, len, -1, out);
    }
    if (f != stdout) fclose(f);
    free(data);
    return code;
}
"#;

// ── Rust ──────────────────────────────────────────────────────────────────────

/// The Rust application: `<dir>/rust/refapp.rs`, to put in the generated crate
/// as `src/bin/refapp.rs`; `cargo build --bin refapp` (dgtlrift/cddlc#164).
pub fn rust_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/rust/refapp.rs"),
        content: rust_app(module, opts),
    }
}

fn rust_app(module: &IrModule, opts: &CodegenOptions) -> String {
    // Rust renames a rule whose type would hide one the crate uses (#191).
    let renames = cddlc_codegen::rust_reserved_renames(module);
    let krate = format!("{}_cbor", cddlc_codegen::to_snake_case(&module.name));
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "\n//! Reference application (Rust): decodes, re-encodes and reports (docs/interop.md).\n",
    );
    s.push_str(
        "//! Put it in the generated crate as src/bin/refapp.rs: cargo build --bin refapp\n\n",
    );
    s.push_str(&format!(
        "use {krate}::cddlc_runtime::errors::{{self, DecodeFailure}};\n\n"
    ));
    s.push_str("/// The types, by CDDL name: decode bytes to a value and encode it again.\n");
    s.push_str("fn codec(kind: &str, data: &[u8]) -> Option<Result<Result<Vec<u8>, String>, DecodeFailure>> {\n");
    s.push_str("    Some(match kind {\n");
    for (name, def) in &module.types {
        let ty = renamed(name, &renames);
        // A flat array, or one or a map whose count is checked
        // (dgtlrift/cddlc#505), has its own decode and encode functions.
        let counted = |o: &cddlc_ir::Occurrence| {
            let (min, max) = cddlc_codegen::repeat_bounds(o);
            min > 0 || max.is_some()
        };
        let flat = match def {
            cddlc_ir::TypeDef::Array(a) => a.flat || counted(&a.occurrence),
            cddlc_ir::TypeDef::Map(m) => counted(&m.occurrence),
            _ => false,
        };
        // dCBOR: a table on its own is a `BTreeMap`, in its keys' order
        // (dgtlrift/cddlc#506).
        let sorted = if opts.dcbor {
            format!(".map(|mut b| {{ {krate}::dcbor_sort(&mut b); b }})")
        } else {
            String::new()
        };
        if flat {
            let snake = cddlc_codegen::to_snake_case(name);
            s.push_str(&format!(
                "        {name:?} => {{\n            let mut d = minicbor::Decoder::new(data);\n            match {krate}::decode_{snake}(&mut d, &mut ()) {{\n                Ok(v) if d.position() == data.len() => Ok(encode_with(|e| {krate}::encode_{snake}(&v, e, &mut ())){sorted}),\n                Ok(_) => Err(DecodeFailure {{ path: \"$\".into(), offset: Some(d.position()), found: None, expected: \"the end of the input\".into(), constraint: false }}),\n                Err(e) => Err(errors::explain(data, &e)),\n            }}\n        }}\n"
            ));
        } else {
            s.push_str(&format!(
                "        {name:?} => errors::decode::<{krate}::{ty}>(data).map(|v| minicbor::to_vec(&v).map_err(|e| e.to_string()){sorted}),\n"
            ));
        }
    }
    s.push_str("        _ => return None,\n    })\n}\n\n");
    s.push_str("const ORDER: &[&str] = &[\n");
    for t in types(module) {
        s.push_str(&format!("    {t:?},\n"));
    }
    s.push_str("];\n");
    s.push_str(RUST_MAIN);
    s
}

const RUST_MAIN: &str = r##"
#[allow(dead_code)]
fn encode_with(
    f: impl FnOnce(&mut minicbor::Encoder<&mut Vec<u8>>) -> Result<(), minicbor::encode::Error<core::convert::Infallible>>,
) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    f(&mut minicbor::Encoder::new(&mut buf)).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One decode and re-encode: the report (one line of JSON), the exit code, the bytes.
fn one(kind: &str, cmd: &str, data: &[u8], index: Option<usize>) -> (String, i32, Option<Vec<u8>>) {
    let mut fields = vec![
        ("language", json_str("rust")),
        ("type", json_str(kind)),
        ("command", json_str(cmd)),
        ("input", json_str(&hex(data))),
    ];
    let (code, bytes) = match std::panic::catch_unwind(|| codec(kind, data).expect("a known type")) {
        Err(_) => {
            fields.push(("outcome", json_str("crash")));
            fields.push(("error", format!("{{\"message\":{}}}", json_str("panic"))));
            (3, None)
        }
        Ok(Err(f)) => {
            fields.push(("outcome", json_str(if f.constraint { "constraint-violation" } else { "decode-error" })));
            // A DecodeFailure says where and why (dgtlrift/cddlc#164).
            let mut e = vec![
                format!("\"message\":{}", json_str(&format!("DecodeError: {f}"))),
                format!("\"path\":{}", json_str(&f.path)),
                format!("\"expected\":{}", json_str(&f.expected)),
            ];
            if let Some(x) = &f.found {
                e.push(format!("\"found\":{}", json_str(x)));
            }
            if let Some(o) = f.offset {
                e.push(format!("\"offset\":{o}"));
            }
            fields.push(("error", format!("{{{}}}", e.join(","))));
            (1, None)
        }
        Ok(Ok(Err(msg))) => {
            fields.push(("outcome", json_str("crash")));
            fields.push(("error", format!("{{\"message\":{}}}", json_str(&format!("encode: {msg}")))));
            (3, None)
        }
        Ok(Ok(Ok(out))) => {
            let same = out == data;
            fields.push(("outcome", json_str(if same { "ok" } else { "mismatch" })));
            fields.push(("output", json_str(&hex(&out))));
            (if !same && cmd == "roundtrip" { 1 } else { 0 }, Some(out))
        }
    };
    if let Some(i) = index {
        fields.push(("index", i.to_string()));
    }
    let body: Vec<String> = fields.iter().map(|(k, v)| format!("{}:{v}", json_str(k))).collect();
    (format!("{{{}}}", body.join(",")), code, bytes)
}

fn write(text: &str, report: Option<&String>) {
    match report {
        Some(p) => {
            let _ = std::fs::write(p, text);
        }
        None => println!("{text}"),
    }
}

const USAGE: &str = "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE] | batch --type T --in ITEMS.hex [--report FILE]";

fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let argv: Vec<String> = std::env::args().collect();
    let cmd = argv.get(1).map(String::as_str).unwrap_or("");
    if !["types", "decode", "roundtrip", "batch"].contains(&cmd) {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    if cmd == "types" {
        println!("{}", ORDER.join("\n"));
        return;
    }
    let rest = &argv[2..];
    if rest.len() % 2 != 0 {
        eprintln!("refapp: options take a value");
        std::process::exit(2);
    }
    let args: std::collections::HashMap<&str, &String> = rest.chunks(2).map(|c| (c[0].as_str(), &c[1])).collect();
    let (Some(kind), Some(path)) = (args.get("--type"), args.get("--in")) else {
        eprintln!("refapp: --type <one of `refapp types`> and --in <file> are required");
        std::process::exit(2);
    };
    if !ORDER.contains(&kind.as_str()) {
        eprintln!("refapp: --type <one of `refapp types`> and --in <file> are required");
        std::process::exit(2);
    }
    let Ok(data) = std::fs::read(path) else {
        eprintln!("refapp: can't read {path}");
        std::process::exit(2);
    };
    let report = args.get("--report").copied();
    if cmd == "batch" {
        // One item per line, in hex; one report per line, with its index
        // (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
        let text = String::from_utf8_lossy(&data).into_owned();
        let mut lines = Vec::new();
        let mut code = 0;
        for (i, line) in text.split_whitespace().enumerate() {
            let Some(item) = unhex(line) else {
                eprintln!("refapp: line {i} isn't hex");
                std::process::exit(2);
            };
            let (r, c, _) = one(kind, "decode", &item, Some(i));
            lines.push(r);
            code = code.max(c);
        }
        write(&lines.join("\n"), report);
        std::process::exit(code);
    }
    let (r, code, bytes) = one(kind, cmd, &data, None);
    if let (Some(out), Some(b)) = (args.get("--out"), bytes) {
        let _ = std::fs::write(out, b);
    }
    write(&r, report);
    std::process::exit(code);
}
"##;

// ── Lua ───────────────────────────────────────────────────────────────────────

/// The Lua application: `<dir>/lua/refapp.lua`, run with the generated
/// module on `LUA_PATH` (`LUA_PATH="src/?.lua;;" lua refapp.lua ...`)
/// (dgtlrift/cddlc#164).
pub fn lua_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/lua/refapp.lua"),
        content: lua_app(module, opts),
    }
}

fn lua_app(module: &IrModule, opts: &CodegenOptions) -> String {
    use backend_lua::{lua_module_name, lua_str, lua_type_name};
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::DashDash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "\n-- Reference application (Lua): decodes, re-encodes and reports (docs/interop.md).\n",
    );
    s.push_str(
        "-- Run it with the module on LUA_PATH: LUA_PATH=\"src/?.lua;;\" lua refapp.lua types\n\n",
    );
    s.push_str(&format!(
        "local M = require({})\n\n",
        lua_str(&lua_module_name(&module.name, opts.namespace.as_deref()))
    ));
    s.push_str("-- The types, by CDDL name.\nlocal TYPES = {\n");
    for t in types(module) {
        s.push_str(&format!("  [{}] = M.{},\n", lua_str(&t), lua_type_name(&t)));
    }
    s.push_str("}\n\nlocal ORDER = {\n");
    for t in types(module) {
        s.push_str(&format!("  {},\n", lua_str(&t)));
    }
    s.push_str("}\n");
    s.push_str(LUA_MAIN);
    s
}

const LUA_MAIN: &str = r##"
local USAGE = "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE] | batch --type T --in ITEMS.hex [--report FILE]"

local function hex(b)
  return (b:gsub(".", function(c) return string.format("%02x", c:byte()) end))
end

local function unhex(h)
  if #h % 2 ~= 0 or h:find("[^%x]") then return nil end
  return (h:gsub("..", function(x) return string.char(tonumber(x, 16)) end))
end

local function json_str(s)
  local esc = { ['"'] = '\\"', ["\\"] = "\\\\", ["\n"] = "\\n", ["\r"] = "\\r", ["\t"] = "\\t" }
  return '"' .. s:gsub('[\0-\31"\\]', function(c) return esc[c] or string.format("\\u%04x", c:byte()) end) .. '"'
end

-- One decode and re-encode: the report (one line of JSON), the exit code, the bytes.
local function one(kind, cmd, data, index)
  local T = TYPES[kind]
  local fields = {
    { "language", json_str("lua") }, { "type", json_str(kind) },
    { "command", json_str(cmd) }, { "input", json_str(hex(data)) },
  }
  local function add(k, v) fields[#fields + 1] = { k, v } end
  local code, out
  local ok, v = pcall(T.decode, data)
  local e = not ok and M.decode_error(v) or nil
  if not ok and e == nil then
    add("outcome", json_str("crash"))
    add("error", "{\"message\":" .. json_str(tostring(v)) .. "}")
    code = 3
  elseif not ok then
    add("outcome", json_str(e.constraint and "constraint-violation" or "decode-error"))
    -- Where and why (dgtlrift/cddlc#164).
    local msg = e.path .. ": expected " .. e.expected .. (e.found and (", found " .. e.found) or "")
    local parts = {
      "\"message\":" .. json_str("DecodeError: " .. msg),
      "\"path\":" .. json_str(e.path),
      "\"expected\":" .. json_str(e.expected),
    }
    if e.found then parts[#parts + 1] = "\"found\":" .. json_str(e.found) end
    if e.offset then parts[#parts + 1] = "\"offset\":" .. string.format("%d", e.offset) end
    add("error", "{" .. table.concat(parts, ",") .. "}")
    code = 1
  else
    local ok2, b = pcall(T.encode, v)
    if not ok2 then
      add("outcome", json_str("crash"))
      add("error", "{\"message\":" .. json_str("encode: " .. tostring(b)) .. "}")
      code = 3
    else
      local same = b == data
      add("outcome", json_str(same and "ok" or "mismatch"))
      add("output", json_str(hex(b)))
      code = (not same and cmd == "roundtrip") and 1 or 0
      out = b
    end
  end
  if index then add("index", string.format("%d", index)) end
  local body = {}
  for i, f in ipairs(fields) do body[i] = json_str(f[1]) .. ":" .. f[2] end
  return "{" .. table.concat(body, ",") .. "}", code, out
end

local function readfile(path)
  local f = io.open(path, "rb")
  if not f then return nil end
  local d = f:read("a")
  f:close()
  return d
end

local function writefile(path, text)
  local f = io.open(path, "wb")
  if f then f:write(text) f:close() end
end

local function emit(text, report)
  if report then writefile(report, text) else io.write(text, "\n") end
end

local function usage(msg)
  io.stderr:write(msg, "\n")
  os.exit(2)
end

local cmd = arg[1] or ""
if cmd ~= "types" and cmd ~= "decode" and cmd ~= "roundtrip" and cmd ~= "batch" then usage(USAGE) end
if cmd == "types" then
  io.write(table.concat(ORDER, "\n"), "\n")
  os.exit(0)
end
if (#arg - 1) % 2 ~= 0 then usage("refapp: options take a value") end
local opts = {}
for i = 2, #arg, 2 do opts[arg[i]] = arg[i + 1] end
local kind, path = opts["--type"], opts["--in"]
if not kind or not path or not TYPES[kind] then
  usage("refapp: --type <one of `refapp types`> and --in <file> are required")
end
local data = readfile(path)
if not data then usage("refapp: can't read " .. path) end
if cmd == "batch" then
  -- One item per line, in hex; one report per line, with its index
  -- (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
  local lines, code, i = {}, 0, 0
  for line in data:gmatch("%S+") do
    local item = unhex(line)
    if not item then usage("refapp: line " .. i .. " isn't hex") end
    local r, c = one(kind, "decode", item, i)
    lines[#lines + 1] = r
    if c > code then code = c end
    i = i + 1
  end
  emit(table.concat(lines, "\n"), opts["--report"])
  os.exit(code)
end
local r, code, out = one(kind, cmd, data)
if opts["--out"] and out then writefile(opts["--out"], out) end
emit(r, opts["--report"])
os.exit(code)
"##;

// ── Dart ──────────────────────────────────────────────────────────────────────

/// The Dart application: `<dir>/dart/refapp.dart`, to put in the generated
/// package as `bin/refapp.dart` (`dart pub get; dart compile exe bin/refapp.dart`)
/// (dgtlrift/cddlc#164).
pub fn dart_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/dart/refapp.dart"),
        content: dart_app(module, opts),
    }
}

fn dart_app(module: &IrModule, opts: &CodegenOptions) -> String {
    // Dart renames a rule whose class would hide a type it uses (#222).
    let renames = cddlc_codegen::dart_reserved_renames(module);
    let lib = backend_dart::dart_pkg(&module.name);
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "\n// Reference application (Dart): decodes, re-encodes and reports (docs/interop.md).\n",
    );
    s.push_str("// Put it in the generated package as bin/refapp.dart: dart compile exe bin/refapp.dart\n\n");
    s.push_str("import 'dart:convert';\nimport 'dart:io';\nimport 'dart:typed_data';\n\n");
    s.push_str(&format!(
        "import 'package:{lib}_cbor/{lib}.dart' as lib;\n\n"
    ));
    s.push_str("/// The types, by CDDL name: decode bytes to a value, and encode it again.\n");
    s.push_str(
        "final types = <String, (Object Function(Uint8List), Uint8List Function(Object))>{\n",
    );
    for (name, def) in &module.types {
        let t = renamed(name, &renames);
        let key = cddlc_codegen::string_literal(name, cddlc_codegen::StringSyntax::JavaScript)
            .replace('$', "\\$");
        let codec = match def {
            cddlc_ir::TypeDef::Array(_)
            | cddlc_ir::TypeDef::Map(_)
            | cddlc_ir::TypeDef::Alias(_) => {
                format!("((b) => lib.decode{t}(b) as Object, (v) => lib.encode{t}(v as lib.{t}))")
            }
            _ => format!("((b) => lib.{t}.decode(b), (v) => (v as lib.{t}).encode())"),
        };
        s.push_str(&format!("  {key}: {codec},\n"));
    }
    s.push_str("};\n\nconst order = <String>[\n");
    for t in types(module) {
        let key = cddlc_codegen::string_literal(&t, cddlc_codegen::StringSyntax::JavaScript)
            .replace('$', "\\$");
        s.push_str(&format!("  {key},\n"));
    }
    s.push_str("];\n");
    s.push_str(DART_MAIN);
    s
}

const DART_MAIN: &str = r##"
const usage = 'usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE] | batch --type T --in ITEMS.hex [--report FILE]';

String hex(List<int> b) => b.map((x) => x.toRadixString(16).padLeft(2, '0')).join();

Uint8List? unhex(String h) {
  if (h.length.isOdd || !RegExp(r'^[0-9a-fA-F]*$').hasMatch(h)) return null;
  return Uint8List.fromList([for (var i = 0; i < h.length; i += 2) int.parse(h.substring(i, i + 2), radix: 16)]);
}

bool listEq(List<int> a, List<int> b) {
  if (a.length != b.length) return false;
  for (var i = 0; i < a.length; i++) {
    if (a[i] != b[i]) return false;
  }
  return true;
}

/// One decode and re-encode: the report, the exit code, and the bytes.
(Map<String, Object?>, int, Uint8List?) one(String kind, String cmd, Uint8List data, [int? index]) {
  final c = types[kind]!;
  final report = <String, Object?>{'language': 'dart', 'type': kind, 'command': cmd, 'input': hex(data)};
  int code;
  Uint8List? out;
  Object value;
  try {
    value = c.$1(data);
  } on lib.DecodeError catch (e) {
    // Where and why (dgtlrift/cddlc#164).
    report['outcome'] = e.constraint ? 'constraint-violation' : 'decode-error';
    report['error'] = {
      'message': e.toString(),
      'path': e.path,
      'expected': e.expected,
      if (e.found != null) 'found': e.found,
      if (e.offset != null) 'offset': e.offset,
    };
    if (index != null) report['index'] = index;
    return (report, 1, null);
  } catch (e) {
    report['outcome'] = 'crash';
    report['error'] = {'message': e.toString()};
    if (index != null) report['index'] = index;
    return (report, 3, null);
  }
  try {
    out = c.$2(value);
    final same = listEq(out, data);
    report['outcome'] = same ? 'ok' : 'mismatch';
    report['output'] = hex(out);
    code = !same && cmd == 'roundtrip' ? 1 : 0;
  } catch (e) {
    report['outcome'] = 'crash';
    report['error'] = {'message': 'encode: $e'};
    code = 3;
    out = null;
  }
  if (index != null) report['index'] = index;
  return (report, code, out);
}

void emit(String text, String? report) {
  if (report != null) {
    File(report).writeAsStringSync(text);
  } else {
    stdout.writeln(text);
  }
}

Never fail(String msg) {
  stderr.writeln(msg);
  exit(2);
}

void main(List<String> argv) {
  final cmd = argv.isEmpty ? '' : argv[0];
  if (!['types', 'decode', 'roundtrip', 'batch'].contains(cmd)) fail(usage);
  if (cmd == 'types') {
    stdout.writeln(order.join('\n'));
    return;
  }
  final rest = argv.sublist(1);
  if (rest.length.isOdd) fail('refapp: options take a value');
  final opts = {for (var i = 0; i < rest.length; i += 2) rest[i]: rest[i + 1]};
  final kind = opts['--type'], path = opts['--in'];
  if (kind == null || path == null || !types.containsKey(kind)) {
    fail('refapp: --type <one of `refapp types`> and --in <file> are required');
  }
  final Uint8List data;
  try {
    data = File(path).readAsBytesSync();
  } catch (_) {
    fail("refapp: can't read $path");
  }
  if (cmd == 'batch') {
    // One item per line, in hex; one report per line, with its index
    // (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
    final lines = <String>[];
    var code = 0;
    var i = 0;
    for (final line in utf8.decode(data, allowMalformed: true).split(RegExp(r'\s+')).where((l) => l.isNotEmpty)) {
      final item = unhex(line) ?? fail("refapp: line $i isn't hex");
      final (r, c, _) = one(kind, 'decode', item, i);
      lines.add(jsonEncode(r));
      if (c > code) code = c;
      i++;
    }
    emit(lines.join('\n'), opts['--report']);
    exit(code);
  }
  final (r, code, out) = one(kind, cmd, data);
  if (opts['--out'] != null && out != null) File(opts['--out']!).writeAsBytesSync(out);
  emit(jsonEncode(r), opts['--report']);
  exit(code);
}
"##;

// ── Node.js ───────────────────────────────────────────────────────────────────

/// The Node.js application: `<dir>/nodejs/refapp.ts`, to put in the generated
/// package as `src/refapp.ts` and build with it (`npx tsc`); it runs as
/// `node dist/src/refapp.js` (dgtlrift/cddlc#164).
pub fn node_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/nodejs/refapp.ts"),
        content: node_app(module, opts),
    }
}

fn node_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(
        "\n// Reference application (Node.js): decodes, re-encodes and reports (docs/interop.md).\n",
    );
    s.push_str(
        "// Put it in the generated package as src/refapp.ts: npx tsc; node dist/src/refapp.js\n",
    );
    s.push_str("import * as fs from \"node:fs\";\n");
    s.push_str(&format!(
        "import * as lib from \"./{}.js\";\n\n",
        module.name
    ));
    s.push_str("/** The types, by CDDL name: decode bytes to a value, and encode it again. */\n");
    s.push_str("const TYPES: Record<string, { decode: (b: Uint8Array) => unknown; encode: (v: unknown) => Uint8Array }> = {\n");
    for t in types(module) {
        let ty = to_pascal_case(&t);
        s.push_str(&format!(
            "  {}: {{ decode: (b) => lib.decode{ty}(b), encode: (v) => lib.encode{ty}(v as lib.{ty}) }},\n",
            cddlc_codegen::string_literal(&t, cddlc_codegen::StringSyntax::JavaScript)
        ));
    }
    s.push_str("};\n");
    s.push_str(NODE_MAIN);
    s
}

const NODE_MAIN: &str = r#"
const USAGE = "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE] | batch --type T --in ITEMS.hex [--report FILE]";

const hex = (b: Uint8Array): string => Buffer.from(b).toString("hex");

/** Decodes one item and encodes it again: the report, the exit code, and the bytes. */
function one(kind: string, cmd: string, data: Uint8Array): [Record<string, unknown>, number, Uint8Array | undefined] {
  const c = TYPES[kind]!;
  const report: Record<string, unknown> = { language: "nodejs", type: kind, command: cmd, input: hex(data) };
  let value: unknown;
  try {
    value = c.decode(data);
  } catch (e) {
    // A DecodeError says where and why (dgtlrift/cddlc#164).
    const error: Record<string, unknown> = { message: e instanceof Error ? `${e.name}: ${e.message}` : String(e) };
    report.outcome = "decode-error";
    if (e instanceof lib.DecodeError) {
      if (e.constraint) report.outcome = "constraint-violation";
      error.path = e.path;
      error.expected = e.expected;
      if (e.found !== undefined) error.found = e.found;
      if (e.offset !== undefined) error.offset = e.offset;
      if (e.attempts.length > 0) error.attempts = e.attempts;
    }
    report.error = error;
    return [report, 1, undefined];
  }
  let encoded: Uint8Array;
  try {
    encoded = c.encode(value);
  } catch (e) {
    report.outcome = "crash";
    report.error = { message: `encode: ${e instanceof Error ? `${e.name}: ${e.message}` : String(e)}` };
    return [report, 3, undefined];
  }
  report.output = hex(encoded);
  const same = Buffer.compare(Buffer.from(encoded), Buffer.from(data)) === 0;
  report.outcome = same ? "ok" : "mismatch";
  return [report, !same && cmd === "roundtrip" ? 1 : 0, encoded];
}

function write(text: string, path: string | undefined): void {
  if (path) fs.writeFileSync(path, text);
  else console.log(text);
}

function run(cmd: string, args: Record<string, string>): number {
  const kind = args["--type"] ?? "";
  const path = args["--in"];
  if (!(kind in TYPES) || !path) {
    console.error("refapp: --type <one of `refapp types`> and --in <file> are required");
    return 2;
  }
  let data: Uint8Array;
  try {
    data = new Uint8Array(fs.readFileSync(path));
  } catch (e) {
    console.error(`refapp: ${e}`);
    return 2;
  }
  if (cmd === "batch") {
    // One item per line, in hex; one report per line, with its index
    // (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
    const lines: string[] = [];
    let code = 0;
    const items = Buffer.from(data).toString("utf8").split(/\s+/).filter((l) => l !== "");
    for (const [i, line] of items.entries()) {
      if (!/^([0-9a-fA-F]{2})*$/.test(line)) {
        console.error(`refapp: line ${i} isn't hex`);
        return 2;
      }
      const [report, c] = one(kind, "decode", new Uint8Array(Buffer.from(line, "hex")));
      report.index = i;
      lines.push(JSON.stringify(report));
      code = Math.max(code, c);
    }
    write(lines.join("\n"), args["--report"]);
    return code;
  }
  const [report, code, encoded] = one(kind, cmd, data);
  if (args["--out"] && encoded) fs.writeFileSync(args["--out"], encoded);
  write(JSON.stringify(report), args["--report"]);
  return code;
}

function main(argv: string[]): number {
  const cmd = argv[0];
  if (!cmd || !["types", "decode", "roundtrip", "batch"].includes(cmd)) {
    console.error(USAGE);
    return 2;
  }
  if (cmd === "types") {
    console.log(Object.keys(TYPES).join("\n"));
    return 0;
  }
  const rest = argv.slice(1);
  if (rest.length % 2 !== 0) {
    console.error("refapp: options take a value");
    return 2;
  }
  const args: Record<string, string> = {};
  for (let i = 0; i < rest.length; i += 2) args[rest[i]!] = rest[i + 1]!;
  return run(cmd, args);
}

process.exitCode = main(process.argv.slice(2));
"#;

// ── Java ──────────────────────────────────────────────────────────────────────

/// The Java application: `<dir>/java/RefApp.java`, in the generated
/// package, to put beside its classes (`src/main/java/<package>/`).
pub fn java_file(module: &IrModule, dir: &str, opts: &CodegenOptions) -> GeneratedFile {
    GeneratedFile {
        path: format!("{dir}/java/RefApp.java"),
        content: java_app(module, opts),
    }
}

fn java_app(module: &IrModule, opts: &CodegenOptions) -> String {
    let pkg = backend_java::java_package_name(&module.name, opts.namespace.as_deref());
    let mut s = String::new();
    for l in cddlc_codegen::header_comment(opts, cddlc_codegen::CommentStyle::Slash) {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str(&format!("package {pkg};\n"));
    s.push_str(JAVA_IMPORTS);
    s.push_str("\n/** Reference application (Java): decodes, re-encodes and reports (docs/interop.md). */\n");
    s.push_str("public final class RefApp {\n");
    s.push_str(
        "    /** The types, by CDDL name: decode bytes to a value, and encode it again. */\n",
    );
    s.push_str("    static final java.util.Map<String, RefAppCodec> TYPES = new java.util.LinkedHashMap<>();\n\n");
    s.push_str("    static {\n");
    for t in types(module) {
        let c = backend_java::java_type_name(&t);
        s.push_str(&format!(
            "        TYPES.put({}, new RefAppCodec({pkg}.{c}::decode, v -> (({pkg}.{c}) v).encode()));\n",
            backend_java::java_str(&t)
        ));
    }
    s.push_str("    }\n");
    s.push_str(JAVA_MAIN);
    s
}

/// None: the app names JDK classes in full, so a generated class with the same
/// simple name (`Path`, `Files`, `Function`) doesn't clash with an import.
const JAVA_IMPORTS: &str = "";

const JAVA_MAIN: &str = r#"
    record RefAppCodec(java.util.function.Function<byte[], Object> decode, java.util.function.Function<Object, byte[]> encode) {}

    static final String USAGE = "usage: refapp types | decode|roundtrip --type T --in FILE [--out FILE] [--report FILE]"
        + " | batch --type T --in ITEMS.hex [--report FILE]";

    static String hex(byte[] b) {
        java.lang.StringBuilder s = new java.lang.StringBuilder();
        for (byte x : b) {
            s.append(String.format("%02x", x & 0xff));
        }
        return s.toString();
    }

    static byte[] unhex(String h) {
        if (h.length() % 2 != 0) {
            throw new IllegalArgumentException("odd hex length");
        }
        byte[] out = new byte[h.length() / 2];
        for (int i = 0; i < out.length; i++) {
            out[i] = (byte) Integer.parseInt(h.substring(2 * i, 2 * i + 2), 16);
        }
        return out;
    }

    static String jsonString(String s) {
        java.lang.StringBuilder out = new java.lang.StringBuilder("\"");
        for (char c : s.toCharArray()) {
            switch (c) {
                case '"' -> out.append("\\\"");
                case '\\' -> out.append("\\\\");
                case '\n' -> out.append("\\n");
                case '\r' -> out.append("\\r");
                case '\t' -> out.append("\\t");
                default -> {
                    if (c < 0x20) {
                        out.append(String.format("\\u%04x", (int) c));
                    } else {
                        out.append(c);
                    }
                }
            }
        }
        return out.append('"').toString();
    }

    /** A report as one line of JSON: strings, numbers, or a nested map. */
    @SuppressWarnings("unchecked")
    static String json(java.util.Map<String, Object> r) {
        java.lang.StringBuilder out = new java.lang.StringBuilder("{");
        boolean first = true;
        for (java.util.Map.Entry<String, Object> e : r.entrySet()) {
            if (!first) {
                out.append(',');
            }
            first = false;
            out.append(jsonString(e.getKey())).append(':');
            Object v = e.getValue();
            if (v instanceof java.util.Map<?, ?> m) {
                out.append(json((java.util.Map<String, Object>) m));
            } else if (v instanceof Number) {
                out.append(v);
            } else if (v instanceof java.util.List<?> l) {
                out.append('[');
                for (int i = 0; i < l.size(); i++) {
                    if (i > 0) out.append(',');
                    out.append(jsonString(String.valueOf(l.get(i))));
                }
                out.append(']');
            } else {
                out.append(jsonString(String.valueOf(v)));
            }
        }
        return out.append('}').toString();
    }

    static String message(java.lang.Throwable t) {
        String m = t.getMessage();
        return t.getClass().getSimpleName() + (m == null ? "" : ": " + m);
    }

    /** Decodes one item and encodes it again: the report, the exit code, and the bytes. */
    static Object[] one(String kind, String cmd, byte[] data) {
        RefAppCodec c = TYPES.get(kind);
        java.util.Map<String, Object> report = new java.util.LinkedHashMap<>();
        report.put("language", "java");
        report.put("type", kind);
        report.put("command", cmd);
        report.put("input", hex(data));
        Object value;
        try {
            value = c.decode().apply(data);
        } catch (java.lang.Throwable t) {
            report.put("outcome", "decode-error");
            java.util.Map<String, Object> e = new java.util.LinkedHashMap<>();
            e.put("message", message(t));
            // A DecodeError says where and why (dgtlrift/cddlc#164).
            if (t instanceof Cddl.DecodeError d) {
                if (d.constraint) report.put("outcome", "constraint-violation");
                e.put("path", d.path);
                e.put("expected", d.expected);
                if (d.found != null) e.put("found", d.found);
                if (d.offset != null) e.put("offset", d.offset);
                if (!d.attempts.isEmpty()) e.put("attempts", d.attempts);
            }
            report.put("error", e);
            return new Object[] {report, 1, null};
        }
        byte[] encoded;
        try {
            encoded = c.encode().apply(value);
        } catch (java.lang.Throwable t) {
            report.put("outcome", "crash");
            report.put("error", new java.util.LinkedHashMap<>(java.util.Map.of("message", "encode: " + message(t))));
            return new Object[] {report, 3, null};
        }
        report.put("output", hex(encoded));
        boolean same = java.util.Arrays.equals(encoded, data);
        report.put("outcome", same ? "ok" : "mismatch");
        return new Object[] {report, !same && cmd.equals("roundtrip") ? 1 : 0, encoded};
    }

    static void write(String text, String reportPath) throws java.io.IOException {
        if (reportPath != null) {
            java.nio.file.Files.writeString(java.nio.file.Path.of(reportPath), text);
        } else {
            System.out.println(text);
        }
    }

    @SuppressWarnings("unchecked")
    static int run(String cmd, java.util.Map<String, String> args) throws java.io.IOException {
        String kind = args.get("--type");
        String path = args.get("--in");
        String reportPath = args.get("--report");
        if (kind == null || !TYPES.containsKey(kind) || path == null) {
            System.err.println("refapp: --type <one of `refapp types`> and --in <file> are required");
            return 2;
        }
        if (cmd.equals("batch")) {
            // One item per line, in hex; one report per line, with its index
            // (dgtlrift/cddlc#281). Exit: the worst of the items' codes.
            java.util.List<String> lines = new java.util.ArrayList<>();
            int code = 0;
            String[] items = java.nio.file.Files.readString(java.nio.file.Path.of(path), java.nio.charset.StandardCharsets.US_ASCII).trim().split("\\s+");
            for (int i = 0; i < items.length; i++) {
                if (items[i].isEmpty()) {
                    continue;
                }
                Object[] r = one(kind, "decode", unhex(items[i]));
                java.util.Map<String, Object> report = (java.util.Map<String, Object>) r[0];
                report.put("index", i);
                lines.add(json(report));
                code = Math.max(code, (Integer) r[1]);
            }
            write(String.join("\n", lines), reportPath);
            return code;
        }
        Object[] r = one(kind, cmd, java.nio.file.Files.readAllBytes(java.nio.file.Path.of(path)));
        String out = args.get("--out");
        if (out != null && r[2] != null) {
            java.nio.file.Files.write(java.nio.file.Path.of(out), (byte[]) r[2]);
        }
        write(json((java.util.Map<String, Object>) r[0]), reportPath);
        return (Integer) r[1];
    }

    public static void main(String[] argv) throws java.io.IOException {
        if (argv.length < 1 || !java.util.List.of("types", "decode", "roundtrip", "batch").contains(argv[0])) {
            System.err.println(USAGE);
            System.exit(2);
        }
        if (argv[0].equals("types")) {
            System.out.println(String.join("\n", TYPES.keySet()));
            return;
        }
        if ((argv.length - 1) % 2 != 0) {
            System.err.println("refapp: options take a value");
            System.exit(2);
        }
        java.util.Map<String, String> args = new java.util.HashMap<>();
        for (int i = 1; i < argv.length; i += 2) {
            args.put(argv[i], argv[i + 1]);
        }
        System.exit(run(argv[0], args));
    }
}
"#;
