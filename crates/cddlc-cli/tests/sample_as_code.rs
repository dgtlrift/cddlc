//! `cddlc sample --seed N --count N --as python` (dgtlrift/cddlc#281): each
//! type's random values as code that builds them with the generated classes.

use std::path::PathBuf;

fn run(args: &[&str]) -> (String, String, bool) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(args)
        .output()
        .expect("failed to run cddlc");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.success(),
    )
}

fn schema() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cddlc-sample-as-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("shop.cddl");
    std::fs::write(
        &p,
        "order = { id: uint, items: [* item] }\nitem = [name: tstr, qty: uint]\n",
    )
    .unwrap();
    p
}

#[test]
fn every_types_values_as_python() {
    let s = schema();
    let (py, err, ok) = run(&[
        "sample",
        "--cddl",
        s.to_str().unwrap(),
        "--seed",
        "4",
        "--count",
        "3",
        "--as",
        "python",
    ]);
    assert!(ok, "{err}");
    assert!(py.contains("import shop as lib"), "{py}");
    assert_eq!(py.matches("VALUES[\"order\"].append((").count(), 3, "{py}");
    assert_eq!(py.matches("VALUES[\"item\"].append((").count(), 3, "{py}");
    assert!(
        py.contains("VALUES[\"order\"].append((4, lambda: lib.Order(id="),
        "{py}"
    );
}

#[test]
fn one_types_values() {
    let s = schema();
    let (py, err, ok) = run(&[
        "sample",
        "--cddl",
        s.to_str().unwrap(),
        "--type",
        "item",
        "--seed",
        "1",
        "--count",
        "2",
        "--as",
        "python",
    ]);
    assert!(ok, "{err}");
    assert!(!py.contains("VALUES[\"order\"]"), "{py}");
    assert!(
        py.contains("VALUES[\"item\"].append((2, lambda: lib.Item(name="),
        "{py}"
    );
}
