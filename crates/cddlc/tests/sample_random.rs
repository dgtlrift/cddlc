//! `cddlc sample --seed N --count N` (dgtlrift/cddlc#281): random values, the
//! same for the same seed, one per line or as a CBOR sequence.

use std::path::PathBuf;

fn run(args: &[&str]) -> (Vec<u8>, String, bool) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_cddlc"))
        .args(args)
        .output()
        .expect("failed to run cddlc");
    (
        out.stdout,
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.success(),
    )
}

/// The schema, in a directory of each test's own: the tests run in parallel, and
/// one rewriting a shared file while another reads it gives "no rules".
fn schema() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("cddlc-sample-random-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("s.cddl");
    std::fs::write(
        &p,
        "step = { id: uint, ok: bool / result, ? note: tstr }\nresult = [code: int, text: tstr]\n",
    )
    .unwrap();
    p
}

#[test]
fn a_seed_gives_the_same_values_each_time() {
    let s = schema();
    let s = s.to_str().unwrap();
    let args = [
        "sample", "--cddl", s, "--seed", "5", "--count", "20", "--format", "diag",
    ];
    let (a, err, ok) = run(&args);
    assert!(ok, "{err}");
    let (b, _, _) = run(&args);
    assert_eq!(a, b);
    let text = String::from_utf8(a).unwrap();
    assert_eq!(text.lines().count(), 20, "{text}");
    // Value 3 of a run from seed 5 is the value of seed 8.
    let (one, _, _) = run(&["sample", "--cddl", s, "--seed", "8", "--format", "diag"]);
    assert_eq!(
        String::from_utf8(one).unwrap().trim(),
        text.lines().nth(3).unwrap()
    );
}

#[test]
fn cbor_output_is_a_sequence_of_values() {
    let s = schema();
    let (bytes, err, ok) = run(&[
        "sample",
        "--cddl",
        s.to_str().unwrap(),
        "--seed",
        "1",
        "--count",
        "10",
        "--format",
        "cbor",
    ]);
    assert!(ok, "{err}");
    let mut rest = &bytes[..];
    let mut n = 0;
    while !rest.is_empty() {
        let mut cursor = std::io::Cursor::new(rest);
        let _: ciborium::Value = ciborium::from_reader(&mut cursor).expect("a CBOR item");
        rest = &rest[cursor.position() as usize..];
        n += 1;
    }
    assert_eq!(n, 10);
}

#[test]
fn count_needs_a_seed() {
    let s = schema();
    let (_, err, ok) = run(&["sample", "--cddl", s.to_str().unwrap(), "--count", "3"]);
    assert!(!ok);
    assert!(err.contains("--seed"), "{err}");
}
