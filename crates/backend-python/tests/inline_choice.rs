//! A member whose type is an inline choice of different types
//! (`ok: bool / result`) decodes as the first alternative that takes it, and
//! encodes as the alternative its value's type is (dgtlrift/cddlc#270).

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn inline_choice_is_checked_both_ways() {
    let src = "step = { ok: bool / result }\nresult = [code: int, text: tstr]";
    let parsed = parse_cddl(src, PathBuf::from("c.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    let py: String = out.files.iter().map(|f| f.content.as_str()).collect();
    assert!(
        py.contains("f_ok = _choice(raw[\"ok\"], at + \".ok\", \"bool / result\", (\"bool\", lambda _v: _bool(_v, at + \".ok\")), (\"result\", lambda _v: Result._from_raw(_v, at + \".ok\")))"),
        "{py}"
    );
    assert!(
        py.contains("m[\"ok\"] = (self.ok if isinstance(self.ok, bool) else self.ok._to_raw() if isinstance(self.ok, Result) else _no_alternative(self.ok, \"bool / result\"))"),
        "{py}"
    );
    assert!(
        py.contains("def _choice(v: Any, at: str, choice: str, *alts: Any) -> Any:"),
        "{py}"
    );
}
