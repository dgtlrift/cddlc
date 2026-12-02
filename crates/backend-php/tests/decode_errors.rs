//! A decode error says where and why (dgtlrift/cddlc#164): each member is
//! decoded a step down from its map or array, a member the map lacks is an
//! error at the map, a broken control is reported at the item it was read
//! from, and a choice says why each alternative didn't decode.

use std::path::PathBuf;

use backend_php::PhpBackend;
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn file(src: &str, path: &str) -> String {
    let parsed = parse_cddl(src, PathBuf::from("t.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    PhpBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path}"))
        .content
}

#[test]
fn members_decode_a_step_down() {
    let c = file(
        "plan = { name: tstr, steps: [* step], ? \"odd key\": uint }\nstep = [id: uint, ok: bool]",
        "t-cbor/src/Plan.php",
    );
    assert!(
        c.contains("R::step(\".name\", static fn () => R::asText($m[\"name\"]"),
        "{c}"
    );
    assert!(
        c.contains("R::step(\".steps\", static fn () => PlanSteps::fromRaw($m[\"steps\"]))"),
        "{c}"
    );
    assert!(c.contains("R::step(\"[\\\"odd key\\\"]\""), "{c}");
    assert!(
        c.contains("R::requireAll($m, [\"name\", \"steps\"], \"Plan\", $map);"),
        "{c}"
    );
    let step = file(
        "plan = { steps: [* step] }\nstep = [id: uint, ok: bool]",
        "t-cbor/src/Step.php",
    );
    assert!(
        step.contains("R::step(\"[0]\", static fn () => R::asUint($a[0]"),
        "{step}"
    );
    assert!(
        step.contains("R::step(\"[1]\", static fn () => R::asBool($a[1]"),
        "{step}"
    );
}

#[test]
fn a_broken_control_is_reported_at_its_item() {
    let c = file("r = { n: uint .le 5 }", "t-cbor/src/R_.php");
    assert!(
        c.contains("R::violated(\"R_.n\", \"value must be <= 5\", \".n\")"),
        "{c}"
    );
    assert!(
        c.contains("return R::validating($raw, static fn () => self::validate(new self("),
        "{c}"
    );
}

#[test]
fn a_choice_says_why_each_alternative_failed() {
    let c = file(
        "shape = circle / square\ncircle = { r: uint }\nsquare = { side: uint }",
        "t-cbor/src/Shape.php",
    );
    assert!(c.contains("$attempts = [];"), "{c}");
    assert!(
        c.contains("$attempts[] = \"circle\" . ': ' . $e->getMessage();"),
        "{c}"
    );
    assert!(
        c.contains("R::noVariant(\"Shape\", \"one of circle / square\", $item, $attempts);"),
        "{c}"
    );
    let level = file("level = \"low\" / \"high\"", "t-cbor/src/Level.php");
    assert!(
        level.contains("R::noVariant(\"Level\", \"one of \\\"low\\\" / \\\"high\\\"\", $item)"),
        "{level}"
    );
}
