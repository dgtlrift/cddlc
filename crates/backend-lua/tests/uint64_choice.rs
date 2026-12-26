//! A uint above 2^63 is held as its 64-bit pattern, a negative Lua integer.
//! In a choice whose only integer is `uint` (`bool / uint`), such a value is
//! written back unsigned, not as a negative integer (dgtlrift/cddlc#500).
//! Runs under Lua 5.3 or later when one is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_lua::LuaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn module() -> (String, String) {
    let src = "r = { ? flag: bool / uint, ? n: int / bool }";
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
fn a_uint_only_choice_encodes_its_integers_unsigned() {
    let (_, s) = module();
    assert!(s.contains("R.from_lua_u(v.flag)"), "{s}");
    // `int / bool` has negative integers of its own.
    assert!(s.contains("R.from_lua(v.n)"), "{s}");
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
fn a_uint_past_2_63_round_trips_in_a_choice() {
    let Some(lua) = lua() else {
        eprintln!("skipped: no Lua 5.3 or later");
        return;
    };
    let (path, content) = module();
    let dir = std::env::temp_dir().join(format!("cddlc-lua-uint64-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let name = Path::new(&path).file_name().expect("name").to_owned();
    std::fs::write(dir.join(&name), content).expect("write module");
    let modname = Path::new(&name)
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    // {"flag": 17706551433532105516, "n": -5}
    let script = format!(
        "local M = require(\"{modname}\")\n\
         local bytes = \"\\xa2\\x64flag\\x1b\\xf5\\xba\\x4e\\xb7\\x28\\xdd\\x63\\x2c\\x61n\\x24\"\n\
         local v = M.R.decode(bytes)\n\
         assert(M.R.encode(v) == bytes, \"not the same bytes\")\n\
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
