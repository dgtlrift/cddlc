//! Node.js decoders that check types and say where and why (dgtlrift/cddlc#164):
//! a `DecodeError` with a path from the root, the byte offset, the item found
//! and what was expected. The decoder converted (`String(x)`, `Number(x)`)
//! rather than checked.

use std::path::PathBuf;

use backend_nodejs::NodeJsBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn source(src: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    NodeJsBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path.ends_with("src/t.ts"))
        .expect("the source file")
        .content
}

const SCHEMA: &str =
    "msg = { id: uint, \"a b\": tstr, value: float, ? at: #6.1(uint), kind: kind }\n\
                      kind = point / line\n\
                      point = [x: int]\n\
                      line = [x: int, y: int .le 9]\n\
                      list = [* msg]\n";

#[test]
fn the_runtime_has_decode_errors() {
    let ts = source(SCHEMA);
    for want in [
        "export class DecodeError extends Error {",
        "function $uint(v: unknown, at: string): bigint {",
        "function $offset(data: Uint8Array, path: string): number | undefined {",
        "function $decode<T>(data: Uint8Array, from: (raw: unknown, at: string) => T): T {",
    ] {
        assert!(ts.contains(want), "{want}\n{ts}");
    }
}

#[test]
fn members_are_checked_at_their_paths() {
    let ts = source(SCHEMA);
    assert!(ts.contains("export function decodeMsg(data: Uint8Array): Msg {\n  return $decode(data, fromCborMsg);"), "{ts}");
    assert!(
        ts.contains("export function fromCborMsg(raw: unknown, at: string = \"$\"): Msg {"),
        "{ts}"
    );
    assert!(ts.contains("$uint(m[\"id\"], at + \".id\")"), "{ts}");
    assert!(
        ts.contains("$text(m[\"a b\"], at + \"[\\\"a b\\\"]\")"),
        "{ts}"
    );
    assert!(ts.contains("$float(m[\"value\"], at + \".value\")"), "{ts}");
    assert!(
        ts.contains("$uint($tag(m[\"at\"], 1, at + \".at\"), at + \".at\")"),
        "{ts}"
    );
    assert!(
        ts.contains("fromCborKind(m[\"kind\"], at + \".kind\")"),
        "{ts}"
    );
    assert!(!ts.contains("String(m["), "no unchecked conversions: {ts}");
}

#[test]
fn missing_unknown_items_and_constraints() {
    let ts = source(SCHEMA);
    assert!(
        ts.contains("throw new DecodeError(at, \"member 'id' (Msg)\", $diag(m));"),
        "{ts}"
    );
    assert!(
        ts.contains(
            "throw new DecodeError(at + $seg(key), \"no other members (Msg)\", $diag(m[key]));"
        ),
        "{ts}"
    );
    assert!(
        ts.contains("map((item, i) => fromCborMsg(item, at + \"[\" + (i) + \"]\"))"),
        "{ts}"
    );
    assert!(
        ts.contains("throw $constraint(at + \"[\" + (1) + \"]\", "),
        "{ts}"
    );
}

#[test]
fn a_choice_says_why_each_alternative_failed() {
    let ts = source(SCHEMA);
    assert!(ts.contains("catch (e) { attempts.push(\"point: \""), "{ts}");
    assert!(ts.contains("throw new DecodeError(at, \"one of Kind's alternatives\", $diag(inner), false, attempts);"), "{ts}");
}
