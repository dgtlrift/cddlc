//! The reference applications (dgtlrift/cddlc#163, #164): emitted with the
//! interop output for C++, C# and Python, each knowing every type by its CDDL
//! name.

use std::path::PathBuf;

use backend_interop::{generate, InteropLangs};
use cddlc_codegen::CodegenOptions;
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn files(langs: InteropLangs) -> Vec<(String, String)> {
    let src = "sensor-reading = { id: tstr, value: float32 }\nstatus = \"ok\" / \"error\"";
    let parsed = parse_cddl(src, PathBuf::from("iot.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    generate(&m, &langs, &CodegenOptions::default())
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

fn get<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    &files
        .iter()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| panic!("{path}"))
        .1
}

#[test]
fn apps_for_cpp_csharp_python() {
    let f = files(InteropLangs {
        cpp: true,
        csharp: true,
        python: true,
        ..Default::default()
    });
    let py = get(&f, "iot-interop/python/refapp.py");
    assert!(py.contains("import iot as lib"), "{py}");
    assert!(
        py.contains("\"sensor-reading\": lib.SensorReading,"),
        "{py}"
    );
    let cpp = get(&f, "iot-interop/cpp/refapp.cpp");
    assert!(
        cpp.contains("{\"sensor-reading\", &roundtrip<SensorReading>},"),
        "{cpp}"
    );
    assert!(cpp.contains("{\"status\", &roundtrip<Status>},"), "{cpp}");
    let cs = get(&f, "iot-interop/csharp/refapp/Program.cs");
    assert!(
        cs.contains("[\"sensor-reading\"] = (data => global::Iot.SensorReading.FromCbor(data)"),
        "{cs}"
    );
    assert!(
        cs.contains("e is global::Iot.CborDecodeException d"),
        "{cs}"
    );
    let proj = get(&f, "iot-interop/csharp/refapp/iot-cbor.RefApp.csproj");
    assert!(
        proj.contains("<ProjectReference Include=\"../src/iot-cbor.csproj\" />"),
        "{proj}"
    );
}

#[test]
fn no_apps_for_other_languages() {
    // Rust has one (refapp_rust.rs); Lua has none yet.
    let f = files(InteropLangs {
        lua: true,
        ..Default::default()
    });
    assert!(!f.iter().any(|(p, _)| p.contains("refapp")));
}

/// `batch`: one item per line, one report per line with its index
/// (dgtlrift/cddlc#281), in each language.
#[test]
fn apps_have_a_batch_command() {
    let f = files(InteropLangs {
        cpp: true,
        csharp: true,
        python: true,
        ..Default::default()
    });
    let py = get(&f, "iot-interop/python/refapp.py");
    assert!(py.contains("if cmd == \"batch\":"), "{py}");
    assert!(py.contains("report[\"index\"] = index"), "{py}");
    let cpp = get(&f, "iot-interop/cpp/refapp.cpp");
    assert!(cpp.contains("if (cmd == \"batch\") {"), "{cpp}");
    assert!(cpp.contains("\", \\\"index\\\": \""), "{cpp}");
    let cs = get(&f, "iot-interop/csharp/refapp/Program.cs");
    assert!(cs.contains("if (cmd == \"batch\")"), "{cs}");
    assert!(cs.contains("report[\"index\"] = index;"), "{cs}");
}

/// `fill` (Python): values built with the generated classes, encoded,
/// decoded and compared with what they were built as (dgtlrift/cddlc#281).
#[test]
fn python_app_has_a_fill_command() {
    let f = files(InteropLangs {
        python: true,
        ..Default::default()
    });
    let py = get(&f, "iot-interop/python/refapp.py");
    assert!(
        py.contains("def fill(values_path, only, report_path):"),
        "{py}"
    );
    assert!(py.contains("if back == value:"), "{py}");
    assert!(py.contains("report[\"outcome\"] = \"changed\""), "{py}");
}

/// `fill` (C#): values compiled in as RefAppValues, compared with what comes
/// back by value (dgtlrift/cddlc#281).
#[test]
fn csharp_app_has_a_fill_command() {
    let f = files(InteropLangs {
        csharp: true,
        ..Default::default()
    });
    let cs = get(&f, "iot-interop/csharp/refapp/Program.cs");
    assert!(
        cs.contains("static int Fill(string? only, out string text)"),
        "{cs}"
    );
    assert!(cs.contains("GetType(\"RefAppValues\")"), "{cs}");
    assert!(
        cs.contains("static bool Same(object? a, object? b)"),
        "{cs}"
    );
}

/// `fill` (C++): values compiled in from refapp_values.hpp, compared with
/// `operator==` after `decode_bytes` (dgtlrift/cddlc#281).
#[test]
fn cpp_app_has_a_fill_command() {
    let f = files(InteropLangs {
        cpp: true,
        ..Default::default()
    });
    let cpp = get(&f, "iot-interop/cpp/refapp.cpp");
    assert!(
        cpp.contains(
            "static std::string fill_one(const T &value, const char *kind, uint64_t seed) {"
        ),
        "{cpp}"
    );
    assert!(
        cpp.contains("#if __has_include(\"refapp_values.hpp\")"),
        "{cpp}"
    );
    assert!(cpp.contains("for (auto make : RF_VALUES) {"), "{cpp}");
}
