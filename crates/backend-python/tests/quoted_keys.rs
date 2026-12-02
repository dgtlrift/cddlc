//! A member named by a quoted key that isn't a Python identifier becomes one
//! (dgtlrift/cddlc#271): `odd_key`, `_2nd`, and `class_` for a keyword; the
//! key stays as written.

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn quoted_keys_become_identifiers() {
    let src = "m = { ? \"odd key\": uint, \"2nd\": uint, \"class\": tstr, \"decode\": bool }";
    let parsed = parse_cddl(src, PathBuf::from("q.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    let py: String = out.files.iter().map(|f| f.content.as_str()).collect();
    assert!(py.contains("    odd_key: Optional[int] = None"), "{py}");
    assert!(py.contains("    _2nd: int"), "{py}");
    assert!(py.contains("    class_: str"), "{py}");
    assert!(py.contains("    decode_: bool"), "{py}");
    assert!(py.contains("m[\"odd key\"] = "), "{py}");
    assert!(
        py.contains("f_class_ = _str(raw[\"class\"], at + \".class\")"),
        "{py}"
    );
}
