//! The Lua reference application (dgtlrift/cddlc#164): one script, run with the
//! generated module on `LUA_PATH`, reporting what `M.decode_error` says of a
//! failed decode. It runs under Lua 5.3 or later when one is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use backend_interop::{generate, InteropLangs};
use backend_lua::LuaBackend;
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::{lower, IrModule};
use cddlc_parser::parse_cddl;

const SCHEMA: &str = "msg = { id: uint }\npairs = [* (k: tstr, v: int)]";

fn module(src: &str) -> IrModule {
    let parsed = parse_cddl(src, PathBuf::from("demo.cddl")).expect("parse");
    lower(&parsed.value, 16, 64).expect("lower").module
}

fn app(src: &str, format: Format) -> Option<String> {
    let langs = InteropLangs {
        lua: true,
        ..Default::default()
    };
    let opts = CodegenOptions {
        format,
        ..CodegenOptions::default()
    };
    generate(&module(src), &langs, &opts)
        .into_iter()
        .find(|f| f.path.ends_with("lua/refapp.lua"))
        .map(|f| f.content)
}

#[test]
fn the_app_reports_where_a_decode_failed() {
    let a = app(SCHEMA, Format::Cbor).expect("the app");
    assert!(a.contains("local M = require(\"demo\")"), "{a}");
    assert!(a.contains("  [\"msg\"] = M.Msg,"), "{a}");
    assert!(
        a.contains("local e = not ok and M.decode_error(v) or nil"),
        "{a}"
    );
    assert!(
        a.contains("local ORDER = {\n  \"msg\",\n  \"pairs-entry\",\n  \"pairs\",\n}"),
        "{a}"
    );
}

#[test]
fn no_app_for_json() {
    assert!(app(SCHEMA, Format::Json).is_none());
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
fn the_app_runs() {
    let Some(lua) = lua() else {
        eprintln!("skipped: no Lua 5.3 or later");
        return;
    };
    let dir = std::env::temp_dir().join(format!("cddlc-lua-refapp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let lib = LuaBackend
        .generate(&module(SCHEMA), &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with(".lua") && f.path.contains("/src/"))
        .expect("the module");
    let name = Path::new(&lib.path).file_name().expect("name").to_owned();
    std::fs::write(dir.join(name), lib.content).expect("write module");
    std::fs::write(
        dir.join("refapp.lua"),
        app(SCHEMA, Format::Cbor).expect("app"),
    )
    .expect("write app");
    let run = |args: &[&str]| {
        Command::new(lua)
            .arg("refapp.lua")
            .args(args)
            .current_dir(&dir)
            .env("LUA_PATH", "./?.lua;;")
            .output()
            .expect("run lua")
    };
    // {"id": 7} decodes and encodes to the same bytes.
    std::fs::write(dir.join("ok.cbor"), [0xa1, 0x62, b'i', b'd', 0x07]).expect("write");
    let ok = run(&["decode", "--type", "msg", "--in", "ok.cbor"]);
    // ["a", 1, "b", "x"]: the second group's v is the array's item 3.
    std::fs::write(
        dir.join("bad.cbor"),
        [0x84, 0x61, b'a', 0x01, 0x61, b'b', 0x61, b'x'],
    )
    .expect("write");
    let bad = run(&["decode", "--type", "pairs", "--in", "bad.cbor"]);
    let types = run(&["types"]);
    let _ = std::fs::remove_dir_all(&dir);

    let out = String::from_utf8_lossy(&ok.stdout);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{out}{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(
        out.contains(
            "\"outcome\":\"ok\",\"output\":\"a1626964 07\""
                .replace(' ', "")
                .as_str()
        ),
        "{out}"
    );

    let out = String::from_utf8_lossy(&bad.stdout);
    assert_eq!(
        bad.status.code(),
        Some(1),
        "{out}{}",
        String::from_utf8_lossy(&bad.stderr)
    );
    assert!(out.contains("\"outcome\":\"decode-error\""), "{out}");
    assert!(out.contains("\"path\":\"$[3]\""), "{out}");
    assert!(out.contains("\"found\":\"\\\"x\\\"\""), "{out}");
    assert!(out.contains("\"offset\":6"), "{out}");

    assert_eq!(
        String::from_utf8_lossy(&types.stdout),
        "msg\npairs-entry\npairs\n"
    );
}
