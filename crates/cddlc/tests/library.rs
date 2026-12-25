//! cddlc as a library (dgtlrift/cddlc#111): `load`, `generate` and `Build`.

use std::path::{Path, PathBuf};
use std::process::Command;

use cddlc::{Build, CodegenOptions, Format, Language};

fn write(dir: &Path, name: &str, src: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, src).unwrap();
    p
}

const SENSOR: &str = "\
; Sensor readings.
reading = { id: uint, temp: celsius }
;# include celsius from units
";
const UNITS: &str = "celsius = float\nkelvin = float\n";

#[test]
fn load_reads_the_imports_too() {
    let tmp = tempfile::tempdir().unwrap();
    let sensor = write(tmp.path(), "sensor.cddl", SENSOR);
    let units = write(tmp.path(), "units.cddl", UNITS);
    let loaded = cddlc::load(&[&sensor], &[]).unwrap();
    let names: Vec<&str> = loaded.module.types.keys().map(|k| k.as_str()).collect();
    assert!(names.contains(&"reading"), "{names:?}");
    assert!(names.contains(&"celsius"), "{names:?}");
    assert!(
        !names.contains(&"kelvin"),
        "include names only celsius: {names:?}"
    );
    let canon = |p: &Path| p.canonicalize().unwrap();
    assert_eq!(loaded.sources, vec![canon(&sensor), canon(&units)]);
}

#[test]
fn load_reports_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing.cddl");
    assert!(cddlc::load(&[&missing], &[]).is_err());
    let bad = write(tmp.path(), "bad.cddl", "a = {\n");
    assert!(cddlc::load(&[&bad], &[]).is_err());
    let none: [&Path; 0] = [];
    assert_eq!(
        cddlc::load(&none, &[]).unwrap_err().to_string(),
        "no CDDL input"
    );
}

#[test]
fn generate_every_language() {
    let tmp = tempfile::tempdir().unwrap();
    let sensor = write(
        tmp.path(),
        "sensor.cddl",
        "reading = { id: uint, ? name: tstr }\n",
    );
    let module = cddlc::load(&[&sensor], &[]).unwrap().module;
    for lang in [
        Language::Rust,
        Language::C,
        Language::Cpp,
        Language::CSharp,
        Language::NodeJs,
        Language::Python,
        Language::Dart,
        Language::Go,
        Language::Java,
        Language::Lua,
        Language::Php,
        Language::Swift,
        Language::Zod,
        Language::JsonSchema,
    ] {
        let opts = CodegenOptions {
            lang,
            ..CodegenOptions::default()
        };
        let files = cddlc::generate(&module, &opts).unwrap_or_else(|e| panic!("{lang:?}: {e}"));
        assert!(!files.is_empty(), "{lang:?}");
        assert!(
            files
                .iter()
                .any(|f| f.content.contains("reading") || f.content.contains("Reading")),
            "{lang:?}"
        );
    }
    // Node.js is its own backend now, not Python's.
    let node = cddlc::generate(
        &module,
        &CodegenOptions {
            lang: Language::NodeJs,
            ..CodegenOptions::default()
        },
    )
    .unwrap();
    assert!(
        node.iter().any(|f| f.path.ends_with(".ts")),
        "{:?}",
        node.iter().map(|f| &f.path).collect::<Vec<_>>()
    );
}

#[test]
fn build_writes_a_rust_module() {
    let tmp = tempfile::tempdir().unwrap();
    let sensor = write(tmp.path(), "my-sensor.cddl", SENSOR);
    write(tmp.path(), "units.cddl", UNITS);
    let out = tmp.path().join("out");
    let written = Build::new()
        .file(&sensor)
        .out_dir(&out)
        .cargo_metadata(false)
        .generate()
        .unwrap();
    assert_eq!(written, vec![out.join("my_sensor.rs")]);
    let rs = std::fs::read_to_string(&written[0]).unwrap();
    assert!(rs.contains("pub struct Reading"), "{rs}");
    assert!(!rs.contains("#!["), "inner attributes can't be include!d");
    assert!(
        !rs.contains("feature = \"no-std\""),
        "the crate's own feature is settled"
    );
    // The decode errors are there without an `alloc` feature in the crate
    // that includes the module (dgtlrift/cddlc#375).
    assert!(!rs.contains("feature = \"alloc\""), "{rs}");
    assert!(rs.contains("pub mod errors"), "{rs}");
    assert!(
        rs.contains("Sensor readings."),
        "the boilerplate is in the header"
    );
}

#[test]
fn build_no_std_settles_the_feature_the_other_way() {
    let tmp = tempfile::tempdir().unwrap();
    let sensor = write(
        tmp.path(),
        "s.cddl",
        "r = { id: uint, name: tstr .size (0..8) }\n",
    );
    let std_rs = std::fs::read_to_string(
        &Build::new()
            .file(&sensor)
            .out_dir(tmp.path().join("std"))
            .cargo_metadata(false)
            .generate()
            .unwrap()[0],
    )
    .unwrap();
    let no_std_rs = std::fs::read_to_string(
        &Build::new()
            .file(&sensor)
            .no_std(true)
            .out_dir(tmp.path().join("no_std"))
            .cargo_metadata(false)
            .generate()
            .unwrap()[0],
    )
    .unwrap();
    assert!(no_std_rs.contains("heapless"), "{no_std_rs}");
    assert_ne!(std_rs, no_std_rs);
}

#[test]
fn build_writes_other_languages_as_generate_does() {
    let tmp = tempfile::tempdir().unwrap();
    let sensor = write(tmp.path(), "sensor.cddl", "reading = { id: uint }\n");
    let out = tmp.path().join("out");
    let written = Build::new()
        .file(&sensor)
        .lang(Language::JsonSchema)
        .format(Format::Json)
        .out_dir(&out)
        .cargo_metadata(false)
        .generate()
        .unwrap();
    assert_eq!(written, vec![out.join("sensor.schema.json")]);
    let py = Build::new()
        .file(&sensor)
        .lang(Language::Python)
        .out_dir(&out)
        .cargo_metadata(false)
        .generate()
        .unwrap();
    assert!(
        py.len() > 1 && py.iter().all(|p| p.starts_with(&out) && p.exists()),
        "{py:?}"
    );
}

#[test]
fn build_needs_somewhere_to_write() {
    let tmp = tempfile::tempdir().unwrap();
    let sensor = write(tmp.path(), "sensor.cddl", "reading = { id: uint }\n");
    // Tests don't run with OUT_DIR set.
    if std::env::var_os("OUT_DIR").is_none() {
        let e = Build::new()
            .file(&sensor)
            .cargo_metadata(false)
            .generate()
            .unwrap_err();
        assert!(e.to_string().contains("OUT_DIR"), "{e}");
    }
}

#[test]
fn rust_module_drops_inner_attributes() {
    let lib = "#![cfg_attr(feature = \"no-std\", no_std)]\n#[cfg(feature = \"no-std\")]\nuse a;\n#[cfg(not(feature = \"no-std\"))]\nuse b;\n#[cfg(feature = \"alloc\")]\nmod errors;\n";
    assert_eq!(
        cddlc::rust_module(lib, false),
        "#[cfg(any())]\nuse a;\n#[cfg(not(any()))]\nuse b;\n#[cfg(all())]\nmod errors;\n"
    );
    assert_eq!(
        cddlc::rust_module(lib, true),
        "#[cfg(all())]\nuse a;\n#[cfg(not(all()))]\nuse b;\n#[cfg(any())]\nmod errors;\n"
    );
}

/// A crate whose build.rs uses cddlc::Build, built and run with cargo: the module
/// compiles where it's include!d and round-trips a value. It takes only the Rust
/// backend (dgtlrift/cddlc#333).
/// Run: cargo test -p cddlc --test library build_rs_end_to_end -- --ignored
#[test]
#[ignore]
fn build_rs_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let cddlc_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::create_dir_all(dir.join("schema")).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    write(&dir.join("schema"), "sensor.cddl", SENSOR);
    write(&dir.join("schema"), "units.cddl", UNITS);
    write(
        dir,
        "Cargo.toml",
        &format!(
            r#"[package]
name = "uses-cddlc"
version = "0.1.0"
edition = "2021"

[workspace]

[dependencies]
minicbor = {{ version = "2.3", features = ["derive", "alloc"] }}

[build-dependencies]
cddlc = {{ path = {:?}, default-features = false, features = ["rust"] }}
"#,
            cddlc_dir.display().to_string()
        ),
    );
    write(
        dir,
        "build.rs",
        "fn main() {\n    cddlc::Build::new().file(\"schema/sensor.cddl\").generate().expect(\"cddlc\");\n}\n",
    );
    write(
        &dir.join("src"),
        "main.rs",
        r#"mod sensor {
    include!(concat!(env!("OUT_DIR"), "/sensor.rs"));
}

fn main() {
    let r = sensor::Reading { id: 7, temp: 21.5 };
    let bytes = minicbor::to_vec(&r).unwrap();
    let back: sensor::Reading = minicbor::decode(&bytes).unwrap();
    assert_eq!(back.id, 7);
    println!("ok {}", bytes.len());
}
"#,
    );
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/build-rs-e2e");
    let out = Command::new(env!("CARGO"))
        .args(["run", "-q"])
        .env("CARGO_TARGET_DIR", &target)
        .current_dir(dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.starts_with("ok "),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Only the Rust backend, and not the command's dependencies, is compiled.
    let tree = Command::new(env!("CARGO"))
        .args(["tree", "-q", "-e", "normal,build", "--prefix", "none"])
        .env("CARGO_TARGET_DIR", &target)
        .current_dir(dir)
        .output()
        .unwrap();
    let tree = String::from_utf8_lossy(&tree.stdout);
    assert!(tree.contains("cddlc-backend-rust"), "{tree}");
    for left_out in [
        "cddlc-backend-nodejs",
        "cddlc-backend-c ",
        "cddlc-backend-interop",
        "cddlc-validate",
        "clap ",
    ] {
        assert!(!tree.contains(left_out), "{left_out} is built:\n{tree}");
    }
}
