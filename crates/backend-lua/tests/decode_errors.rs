//! Decode errors that say where and why (dgtlrift/cddlc#164): `M.decode_error`
//! gives the path from the root to the item that failed, its byte offset, the
//! item found and what was expected, as the other languages' reports do. The
//! cases run under Lua 5.3 or later when one is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_lua::LuaBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "readings = [* reading]\n\
                      reading = { id: uint, ? unit: tstr, level: uint .le 9 }\n\
                      stamp = #6.1(uint)\n\
                      pairs = [* (a: int, b: tstr)]";

fn files() -> Vec<(String, String)> {
    let parsed = parse_cddl(SCHEMA, PathBuf::from("errs.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    LuaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

fn module() -> String {
    files()
        .into_iter()
        .find(|(p, _)| p.ends_with(".lua") && p.contains("/src/"))
        .expect("the module")
        .1
}

#[test]
fn the_module_explains_failures() {
    let s = module();
    assert!(s.contains("function M.decode_error(err)"), "{s}");
    // Each item keeps its offset.
    assert!(s.contains("offsets[item] = pos - 1"), "{s}");
}

#[test]
fn a_members_constraint_is_checked_with_its_item() {
    let s = module();
    assert!(
        s.contains("if not (R.ule(v.level, 9)) then R.violated(\"Reading.level\", \"value must be <= 9\") end"),
        "{s}"
    );
    assert!(s.contains("R.unknown(m, k, \"Reading\")"), "{s}");
}

fn lua() -> Option<&'static str> {
    ["lua5.4", "lua54", "lua5.3"].into_iter().find(|l| {
        Command::new(l)
            .arg("-v")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// (type, input in hex, the report `M.decode_error` gives, as
/// `path|offset|found|expected|constraint`).
const CASES: &[(&str, &str, &str)] = &[
    (
        "Readings",
        "82a262696401656c6576656c01a26269646178656c6576656c01",
        "$[1].id|17|\"x\"|an unsigned integer|false",
    ),
    (
        "Readings",
        "81a262696401656c6576656c0a",
        "$[0].level|12|10|value must be <= 9|true",
    ),
    (
        "Readings",
        "81a1656c6576656c01",
        "$[0]|1|map(1)|member 'id' (Reading)|false",
    ),
    (
        "Reading",
        "a362696401656c6576656c01627a7af5",
        "$.zz|15|true|no other members (Reading)|false",
    ),
    (
        "Reading",
        "a2626964fb434aa535d3d0c000656c6576656c01",
        "$.id|4|1.5e+16|an unsigned integer|false",
    ),
    // A tag's content is at the tag; a wrong tag is the whole item.
    ("Stamp", "c16178", "$|0|\"x\"|an unsigned integer|false"),
    ("Stamp", "c201", "$|0|2(1)|tag 1|false"),
    // A repeated group's members are the array's items.
    ("Pairs", "840161610203", "$[3]|5|3|text|false"),
    (
        "Reading",
        "a262696401656c6576656c0100",
        "$|12|0|the end of the input|false",
    ),
    ("Reading", "a2626964", "$|-|-|well-formed CBOR|false"),
];

#[test]
fn failures_say_where_and_why() {
    let Some(lua) = lua() else {
        eprintln!("skipped: no Lua 5.3 or later");
        return;
    };
    let dir = std::env::temp_dir().join(format!("cddlc-lua-decode-errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let module = files()
        .into_iter()
        .find(|(p, _)| p.ends_with(".lua") && p.contains("/src/"))
        .expect("the module");
    let name = Path::new(&module.0).file_name().expect("name").to_owned();
    std::fs::write(dir.join(&name), &module.1).expect("write module");
    let modname = Path::new(&name)
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let mut script = format!("local M = require(\"{modname}\")\n");
    script.push_str(
        "local function unhex(h) return (h:gsub(\"..\", function(x) return string.char(tonumber(x, 16)) end)) end\n",
    );
    for (t, hex, _) in CASES {
        script.push_str(&format!(
            "do\n  local ok, err = pcall(M.{t}.decode, unhex(\"{hex}\"))\n  assert(not ok, \"{hex} decoded\")\n  local e = assert(M.decode_error(err), tostring(err))\n  print(table.concat({{ e.path, e.offset and string.format(\"%d\", e.offset) or \"-\", e.found and (e.found:find(\"^cbor: \") and \"-\" or e.found) or \"-\", e.expected, tostring(e.constraint) }}, \"|\"))\nend\n"
        ));
    }
    std::fs::write(dir.join("cases.lua"), script).expect("write script");
    let out = Command::new(lua)
        .arg("cases.lua")
        .current_dir(&dir)
        .env("LUA_PATH", "./?.lua;;")
        .output()
        .expect("run lua");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Vec<&str> = stdout.lines().collect();
    let want: Vec<&str> = CASES.iter().map(|c| c.2).collect();
    assert_eq!(got, want);
}
