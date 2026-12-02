//! An optional member before a required one, in a record, is read when the
//! array's length says it's there (COSE's Sig_structure).

use std::path::PathBuf;

use backend_csharp::CSharpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

#[test]
fn optional_before_required_is_read() {
    let src = "signed = [context: tstr, body: bstr, ? sign: bstr, aad: bstr]";
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = CSharpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    let cs = &out.files[1].content;
    let at = cs.find("if (count > 3)").expect("the guard");
    let block = &cs[at + "if (count > 3)".len()..];
    assert!(block.trim_start().starts_with('{'), "{cs}");
    let end = block.find("\n        }\n").expect("the block's end");
    assert!(
        block[..end].contains("sign = reader.ReadByteString();"),
        "{cs}"
    );
}
