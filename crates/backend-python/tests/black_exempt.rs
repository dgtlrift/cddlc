//! Generated Python carries black's `# fmt: off` after its header comments, so
//! black leaves the module and its tests as cddlc writes them
//! (scripts/check-generated-format.sh).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn every_python_file_is_marked_and_ends_with_one_newline() {
    let parsed =
        parse_cddl("msg = { id: uint, ? note: tstr }", PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let files = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files;
    let py: Vec<_> = files.iter().filter(|f| f.path.ends_with(".py")).collect();
    assert_eq!(py.len(), 2);
    for f in py {
        let first_code = f
            .content
            .lines()
            .find(|l| !l.starts_with('#') || *l == "# fmt: off")
            .expect("a line");
        assert_eq!(first_code, "# fmt: off", "{}", f.path);
        assert!(
            f.content.ends_with('\n') && !f.content.ends_with("\n\n"),
            "{}",
            f.path
        );
    }
}
