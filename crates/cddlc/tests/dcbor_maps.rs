//! With `--dcbor`, every backend writes a map's entries in the order of their
//! encoded keys, a table's and other entries among the named members too,
//! and keeps a float's width (dgtlrift/cddlc#506). The `--dcbor` build tests
//! and the interop matrix run it end to end; this checks the generated code,
//! for the languages CI builds only too.

use std::path::Path;
use std::process::Command;

const SCHEMA: &str = "device = { id: uint, ? at: float64, * tstr => tstr }\n\
                      counts = { * tstr => uint }\n";

fn generate(lang: &str, dir: &Path) -> String {
    let schema = dir.join("dcbor.cddl");
    std::fs::write(&schema, SCHEMA).unwrap();
    let out = dir.join(lang);
    let ok = Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(["generate", "--dcbor", "-l", lang, "-o"])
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
fn dcbor_sorts_maps() {
    let tmp = tempfile::tempdir().unwrap();
    let cases: &[(&str, &[&str])] = &[
        (
            "c",
            &[
                "cddlc_dcbor_sort(p0, enc->len - len0);",
                "cddlc_fmt_float64(",
            ],
        ),
        (
            "cpp",
            &[
                "cddlc_dcbor_sort(p0, enc->len - len0);",
                "cddlc_fmt_float64(",
            ],
        ),
        ("rust", &["pub fn dcbor_sort(", "dcbor_sort(&mut buf);"]),
        ("go", &["// dCBOR: in the order of the encoded keys"]),
        ("python", &["def _dcbor_item(", "_f64(self.at)"]),
        ("java", &["DCBOR = true;"]),
        ("nodejs", &["const $DCBOR = true;"]),
        ("lua", &["R.dcbor = true"]),
        ("dart", &["_dcborItem(cbor.encode(v), 0)"]),
        (
            "csharp",
            &["Cddl_.DcborSorted(inner.Encode())", "Cddl_.WriteFloat64("],
        ),
        ("swift", &["m = try Cddl.sortPairs(m)"]),
        ("php", &["$m = R::sortPairs($m);"]),
    ];
    for (lang, wants) in cases {
        let src = generate(lang, tmp.path());
        for want in *wants {
            assert!(src.contains(want), "{lang}: no `{want}`");
        }
    }
}
