//! An `any` member is the decoded item itself, so the byte offset decode
//! errors need (dgtlrift/cddlc#164) is kept beside it, not in it: the member
//! is the same as the value it was made from, and round-trips. Runs under Lua
//! 5.3 or later when one is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_lua::LuaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn module() -> (String, String) {
    let parsed =
        parse_cddl("hdr = { alg: int, ? extra: any }", PathBuf::from("ao.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let f = LuaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with(".lua") && f.path.contains("/src/"))
        .expect("the module");
    (f.path, f.content)
}

#[test]
fn offsets_are_kept_beside_the_items() {
    let (_, s) = module();
    assert!(s.contains("offsets[item] = pos - 1"), "{s}");
    assert!(!s.contains("item.p ="), "{s}");
}

fn lua() -> Option<&'static str> {
    ["lua5.4", "lua54", "lua5.3"].into_iter().find(|l| {
        Command::new(l)
            .arg("-v")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

#[test]
fn a_decoded_any_member_is_the_value_it_was_made_from() {
    let Some(lua) = lua() else {
        eprintln!("skipped: no Lua 5.3 or later");
        return;
    };
    let (path, content) = module();
    let dir = std::env::temp_dir().join(format!("cddlc-lua-any-offset-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let name = Path::new(&path).file_name().expect("name").to_owned();
    std::fs::write(dir.join(&name), content).expect("write module");
    let modname = Path::new(&name)
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    // {"alg": 1, "extra": [1, "x"]}
    let script = format!(
        "local M = require(\"{modname}\")\n\
         local bytes = \"\\xa2\\x63alg\\x01\\x65extra\\x82\\x01\\x61x\"\n\
         local v = M.Hdr.decode(bytes)\n\
         assert(v.extra.p == nil, \"an offset in the item\")\n\
         assert(v.extra.v[1].p == nil, \"an offset in its items\")\n\
         assert(M.Hdr.encode(v) == bytes, \"not the same bytes\")\n\
         -- An error still has the offset.\n\
         local ok, err = pcall(M.Hdr.decode, \"\\xa2\\x63alg\\x61x\\x65extra\\x01\")\n\
         assert(not ok)\n\
         print(M.decode_error(err).offset)\n"
    );
    std::fs::write(dir.join("t.lua"), script).expect("write script");
    let out = Command::new(lua)
        .arg("t.lua")
        .current_dir(&dir)
        .env("LUA_PATH", "./?.lua;;")
        .output()
        .expect("run lua");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "5\n");
}
