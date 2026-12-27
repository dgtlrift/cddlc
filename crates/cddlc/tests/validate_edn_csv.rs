//! `cddlc validate --edn` and `--csv` (dgtlrift/cddlc#114), and CBOR input
//! held to CBOR's own types: a text string isn't a `bstr`, an integer isn't a
//! float.
use std::path::Path;

fn validate(dir: &Path, schema: &str, args: &[&str]) -> (String, bool) {
    let cddl = dir.join("schema.cddl");
    std::fs::write(&cddl, schema).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .arg("validate")
        .arg("--cddl")
        .arg(&cddl)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run cddlc");
    (
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        out.status.success(),
    )
}

const READING: &str = "reading = {1: bstr, 2: tstr, ? 3: #6.1(int), ? 4: float32}\n";

#[test]
fn edn_is_checked_as_cbor() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(
        d.join("ok.edn"),
        "# a reading\n{1: h'01 02', 2: \"x\" \"y\", 3: 1(1700000000), 4: 1.5_2}\n",
    )
    .unwrap();
    let (out, ok) = validate(d, READING, &["--edn", "ok.edn"]);
    assert!(ok, "{out}");
    assert!(out.contains("ok.edn: OK (reading)"), "{out}");

    // As CBOR: the tag is needed, the float's width is checked, and text
    // isn't bytes.
    for (name, text, why) in [
        ("untagged.edn", "{1: h'01', 2: \"x\", 3: 1700000000}", "3"),
        ("width.edn", "{1: h'01', 2: \"x\", 4: 1.5_3}", "float32"),
        ("text.edn", "{1: \"AQI\", 2: \"x\"}", "bstr"),
    ] {
        std::fs::write(d.join(name), text).unwrap();
        let (out, ok) = validate(d, READING, &["--diag", name]);
        assert!(!ok, "{name} passed: {out}");
        assert!(
            out.contains(&format!("{name}: FAIL")) && out.contains(why),
            "{out}"
        );
    }

    std::fs::write(d.join("broken.edn"), "{1: h'01',\n 2: }").unwrap();
    let (out, ok) = validate(d, READING, &["--edn", "broken.edn"]);
    assert!(!ok);
    assert!(out.contains("broken.edn: decode error: 2:"), "{out}");
}

#[test]
fn cbor_text_is_not_bytes_and_integers_are_not_floats() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // {1: "notbytes", 2: "x"}: valid base64url text, but text.
    std::fs::write(d.join("text.cbor"), b"\xa2\x01\x68notbytes\x02\x61x").unwrap();
    let (out, ok) = validate(d, READING, &["--cbor", "text.cbor"]);
    assert!(!ok, "{out}");
    // {1: h'01', 2: "x", 4: 2}: an integer where a float32 goes.
    std::fs::write(d.join("int.cbor"), b"\xa3\x01\x41\x01\x02\x61x\x04\x02").unwrap();
    let (out, ok) = validate(d, READING, &["--cbor", "int.cbor"]);
    assert!(!ok, "{out}");

    // JSON keeps its stand-ins: base64url text for bytes, an integer for a
    // float.
    std::fs::write(d.join("r.json"), r#"{"1": "AQI", "2": "x", "4": 2}"#).unwrap();
    let schema = "reading = {\"1\": bstr, \"2\": tstr, ? \"4\": float32}\n";
    let (out, ok) = validate(d, schema, &["--json", "r.json"]);
    assert!(ok, "{out}");
}

#[test]
fn csv_rows_of_text_fields() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("people.csv"), "name,age\r\n\"Smith, J\",42\nLee,7\n").unwrap();

    // The draft's model: every field text, the header the first row.
    let text_schema = "csv = [header, * record]\nheader = [\"name\", \"age\"]\nrecord = [name: text, age: text]\n";
    let (out, ok) = validate(d, text_schema, &["--csv", "people.csv"]);
    assert!(ok, "{out}");

    // With numbers: unquoted numeric fields are numbers.
    let uint_schema = "csv = [header, * record]\nheader = [\"name\", \"age\"]\nrecord = [name: text, age: uint]\n";
    let (out, ok) = validate(d, uint_schema, &["--csv", "people.csv"]);
    assert!(!ok, "ages as text matched uint: {out}");
    assert!(out.contains("$[1][1]: expected uint, found text"), "{out}");
    let (out, ok) = validate(d, uint_schema, &["--csv", "people.csv", "--csv-numbers"]);
    assert!(ok, "{out}");

    // With a header: the rows that follow it.
    let records = "csv = [* [name: text, age: uint]]\n";
    let (out, ok) = validate(
        d,
        records,
        &["--csv", "people.csv", "--csv-header", "--csv-numbers"],
    );
    assert!(ok, "{out}");
}

#[test]
fn no_input_says_which_flags() {
    let dir = tempfile::tempdir().unwrap();
    let (out, ok) = validate(dir.path(), READING, &[]);
    assert!(!ok);
    assert!(
        out.contains("--edn FILE") && out.contains("--csv FILE"),
        "{out}"
    );
}
