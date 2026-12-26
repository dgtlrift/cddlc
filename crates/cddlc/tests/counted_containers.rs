//! Every backend's decoder checks how many entries a map and how many items
//! an array has, as `+` and `n*m` say (`{ + tstr => tstr }`), and Lua and
//! Swift check a choice of primitives' kind (`int / float` takes no text;
//! dgtlrift/cddlc#505). The interop matrix runs it end to end; this checks
//! the generated code, for the languages CI builds only too.

use std::path::Path;
use std::process::Command;

const SCHEMA: &str = "holder = { names: aliases, items: ints, value: int / float }\n\
                      aliases = { + tstr => tstr }\n\
                      ints = [1*3 int]\n";

fn generate(lang: &str, dir: &Path) -> String {
    let schema = dir.join("counted.cddl");
    std::fs::write(&schema, SCHEMA).unwrap();
    let out = dir.join(lang);
    let ok = Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(["generate", "-l", lang, "-o"])
        .arg(&out)
        .arg(&schema)
        .status()
        .expect("run cddlc")
        .success();
    assert!(ok, "{lang}: generate failed");
    let mut src = String::new();
    for entry in walk(&out) {
        // The generated tests are skipped, by their path below `out`.
        let rel = entry.strip_prefix(&out).unwrap_or(&entry);
        if !rel.to_string_lossy().contains("test") {
            src.push_str(&std::fs::read_to_string(&entry).unwrap_or_default());
        }
    }
    src
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p))
        } else {
            out.push(p)
        }
    }
    out
}

#[test]
fn decoders_check_counts_and_kinds() {
    let tmp = tempfile::tempdir().unwrap();
    let cases: &[(&str, &[&str])] = &[
        (
            "c",
            &[
                "/* too few 'aliases' items */",
                "/* too many 'ints' items */",
            ],
        ),
        (
            "cpp",
            &["at least 1 'aliases' entries", "at most 3 'ints' items"],
        ),
        ("rust", &["at least 1 entries", "at most 3 items"]),
        ("go", &["at least 1 entries of ", "at most 3 items of "]),
        (
            "python",
            &["at least 1 entries (Aliases)", "at most 3 items (Ints)"],
        ),
        (
            "java",
            &["needs at least 1 entries", "has more than 3 items"],
        ),
        (
            "nodejs",
            &["at least 1 entries (Aliases)", "at most 3 items (Ints)"],
        ),
        (
            "lua",
            &[
                "R.count(raw, R.size(v), 1, nil, \"Aliases\", \"entries\")",
                "R.count(raw, #v, 1, 3, \"Ints\", \"items\")",
                "R.of_kind(",
            ],
        ),
        (
            "dart",
            &["'Aliases', 'entries')", "_count(", "'Ints', 'items')"],
        ),
        ("csharp", &["at least 1 entries", "at most 3 items"]),
        ("swift", &["Cddl.ofKind("]),
    ];
    for (lang, wants) in cases {
        let src = generate(lang, tmp.path());
        for want in *wants {
            assert!(src.contains(want), "{lang}: no `{want}`");
        }
    }
}
