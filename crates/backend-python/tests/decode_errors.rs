//! A decode error says where and why (dgtlrift/cddlc#164): `DecodeError`
//! carries the path from the root, the byte offset (CBOR), the item found and
//! what was expected; each `_from_raw` is given its path.

use std::path::PathBuf;

use backend_python::PythonBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn source() -> String {
    let src = "plan = { name: tstr, steps: [* step], ? meta: { 1 => uint } }\n\
               step = { id: uint, ok: bool }\n\
               shape = circle / square\n\
               circle = { r: uint }\n\
               square = [side: uint .le 9, label: tstr]";
    let parsed = parse_cddl(src, PathBuf::from("e.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = PythonBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    out.files.iter().map(|f| f.content.as_str()).collect()
}

#[test]
fn runtime_has_decode_error() {
    let py = source();
    assert!(py.contains("class DecodeError(ValueError):"), "{py}");
    assert!(
        py.contains("def _offset(data: bytes, path: str) -> Optional[int]:"),
        "{py}"
    );
    assert!(py.contains("e.offset = _offset(data, e.path)"), "{py}");
    assert!(py.contains("return _decode(cls, data)"), "{py}");
}

#[test]
fn paths_reach_each_item() {
    let py = source();
    assert!(
        py.contains("def _from_raw(cls, raw: Any, at: str = \"$\") -> \"Plan\":"),
        "{py}"
    );
    assert!(
        py.contains("f_name = _str(raw[\"name\"], at + \".name\")"),
        "{py}"
    );
    assert!(
        py.contains(
            "Step._from_raw(item, at + \"[\" + str(_i) + \"]\") for _i, item in enumerate(raw)"
        ),
        "{py}"
    );
    assert!(
        py.contains("_uint(value, at + _seg(key))") || py.contains("_uint(raw[1], at + \"[1]\")"),
        "{py}"
    );
    assert!(py.contains("f_side = _uint(raw[0], at + \"[0]\")"), "{py}");
}

#[test]
fn errors_say_what_was_expected() {
    let py = source();
    assert!(
        py.contains("raise DecodeError(at, \"a map (Plan)\", _diag(raw))"),
        "{py}"
    );
    assert!(
        py.contains("raise DecodeError(at, \"member 'name' (Plan)\", _diag(raw))"),
        "{py}"
    );
    assert!(py.contains("_diag(f_side), constraint=True)"), "{py}");
    assert!(py.contains("attempts.append(f\"Circle: {e}\")"), "{py}");
    assert!(py.contains("_diag(raw), attempts=attempts)"), "{py}");
}
