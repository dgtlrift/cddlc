//! A uint above 2^63 is held as its 64-bit pattern, a negative Lua integer.
//! As a map's key, it is read as its unsigned decimal, and written back
//! unsigned, not as a negative integer (dgtlrift/cddlc#500). Runs under Lua
//! 5.3 or later when one is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_lua::LuaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn module() -> (String, String) {
    let src = "r = { * uint => tstr }\ns = { 18446744073709551615: int, ? 1: int }";
    let parsed = parse_cddl(src, PathBuf::from("uc.cddl")).expect("parse");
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
fn uint_keys_are_written_unsigned() {
    let (_, s) = module();
    assert!(
        s.contains("entries[i] = { R.uint(k), R.text(v[k]) }"),
        "{s}"
    );
    assert!(s.contains("R.uint(0xffffffffffffffff)"), "{s}");
}

/// Lua 5.3 or later: by its versioned name, or `lua` if it says it is.
fn lua() -> Option<&'static str> {
    ["lua5.4", "lua54", "lua5.3", "lua"].into_iter().find(|l| {
        Command::new(l).arg("-v").output().is_ok_and(|o| {
            let v = String::from_utf8_lossy(&o.stdout).into_owned()
                + &String::from_utf8_lossy(&o.stderr);
            o.status.success()
                && (*l != "lua"
                    || v.contains("Lua 5.3")
                    || v.contains("Lua 5.4")
                    || v.contains("Lua 5.5"))
        })
    })
}

#[test]
fn a_uint_key_past_2_63_round_trips() {
    let Some(lua) = lua() else {
        eprintln!("skipped: no Lua 5.3 or later");
        return;
    };
    let (path, content) = module();
    let dir = std::env::temp_dir().join(format!("cddlc-lua-uint64-keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let name = Path::new(&path).file_name().expect("name").to_owned();
    std::fs::write(dir.join(&name), content).expect("write module");
    let modname = Path::new(&name)
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    // {17706551433532105516: "a"} and {18446744073709551615: 1}
    let script = format!(
        "local M = require(\"{modname}\")\n\
         local r = \"\\xa1\\x1b\\xf5\\xba\\x4e\\xb7\\x28\\xdd\\x63\\x2c\\x61a\"\n\
         assert(M.R.encode(M.R.decode(r)) == r, \"not the same bytes (r)\")\n\
         local s = \"\\xa1\\x1b\\xff\\xff\\xff\\xff\\xff\\xff\\xff\\xff\\x01\"\n\
         assert(M.S.encode(M.S.decode(s)) == s, \"not the same bytes (s)\")\n\
         print(\"ok\")\n"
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
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok\n");
}
