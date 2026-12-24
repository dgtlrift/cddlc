//! A float's range is checked on decode, and an optional float member with
//! one is valid Python (dgtlrift/cddlc#343).

use std::path::PathBuf;
use std::process::Command;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SRC: &str = "r = { a: float .le 2.5, ? f: float .ge 0.5, ? g: float .default 1.0 }\n\
                   rr = [x: float .ge 0.5 .lt 1.0, ? y: float .ge 0.5]";

fn module() -> String {
    let parsed = parse_cddl(SRC, PathBuf::from("fr.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("src/fr.py"))
        .expect("the module")
        .content
}

#[test]
fn a_floats_range_is_checked() {
    let s = module();
    assert!(
        s.contains("if not (f_a <= 2.5):\n            raise DecodeError(at + \".a\", \"value must be <= 2.5\", _diag(f_a), constraint=True)"),
        "{s}"
    );
    assert!(
        s.contains("if f_f is not None:\n            if not (f_f >= 0.5):"),
        "{s}"
    );
    assert!(s.contains("if not (f_x < 1.0):"), "{s}");
}

#[test]
fn a_member_with_nothing_to_check_has_no_guard() {
    let s = module();
    assert!(!s.contains("if f_g is not None:"), "{s}");
}

#[test]
fn the_module_is_python() {
    let Ok(out) = Command::new("python3")
        .args(["-c", "import ast, sys; ast.parse(sys.stdin.read())"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin
                .take()
                .expect("stdin")
                .write_all(module().as_bytes())?;
            c.wait_with_output()
        })
    else {
        eprintln!("skipped: no python3");
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_generated_tests_use_a_float_in_range() {
    let parsed = parse_cddl(SRC, PathBuf::from("fr.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let tests = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("test_roundtrip.py"))
        .expect("the tests")
        .content;
    assert!(tests.contains("Rr(x=0.5, y=None)"), "{tests}");
    // The explicit sample keeps 1.5 when it's in range (dgtlrift/cddlc#360).
    assert!(tests.contains("Rr(x=0.5, y=1.5)"), "{tests}");
}
