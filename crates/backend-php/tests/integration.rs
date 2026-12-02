//! The PHP backend's output (dgtlrift/cddlc#172): a Composer package with a
//! class per type, its runtime, and PHPUnit tests. The generated code itself is
//! built and tested by `backend-buildtest` (`test_build_php`).

use std::path::PathBuf;

use backend_php::{php_class, php_namespace, php_prop, PhpBackend};
use cddlc_codegen::{Backend, CodegenOptions, Format};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

fn files_for(src: &str, file: &str, opts: &CodegenOptions) -> Vec<(String, String)> {
    let parsed = parse_cddl(src, PathBuf::from(file)).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    PhpBackend
        .generate(&m, opts)
        .expect("generate")
        .files
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

fn files(src: &str) -> Vec<(String, String)> {
    files_for(src, "iot.cddl", &CodegenOptions::default())
}

fn get<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    &files
        .iter()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| {
            let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
            panic!("{path} not in {paths:?}")
        })
        .1
}

#[test]
fn package_layout() {
    let f = files("reading = { id: uint, ? note: tstr }\nlevel = \"low\" / \"high\"");
    let paths: Vec<&str> = f.iter().map(|(p, _)| p.as_str()).collect();
    for p in [
        "iot-cbor/composer.json",
        "iot-cbor/phpunit.xml.dist",
        "iot-cbor/src/Runtime/Item.php",
        "iot-cbor/src/Runtime/Nil.php",
        "iot-cbor/src/Runtime/CddlException.php",
        "iot-cbor/src/Runtime/R.php",
        "iot-cbor/src/Reading.php",
        "iot-cbor/src/Level.php",
        "iot-cbor/tests/RoundtripTest.php",
    ] {
        assert!(paths.contains(&p), "{p} not in {paths:?}");
    }
    let composer = get(&f, "iot-cbor/composer.json");
    assert!(composer.contains(r#""php": ">=8.1""#), "{composer}");
    assert!(composer.contains(r#""Iot\\": "src/""#), "{composer}");
    assert!(composer.contains(r#""phpunit/phpunit""#), "{composer}");
    let r = get(&f, "iot-cbor/src/Runtime/R.php");
    assert!(r.contains("namespace Iot\\Runtime;"), "{r}");
    assert!(r.contains("// ── CBOR codec"), "{r}");
    assert!(!r.contains("__NS__"), "{r}");
}

#[test]
fn json_gets_the_json_codec() {
    let f = files_for(
        "reading = { id: uint }",
        "iot.cddl",
        &CodegenOptions {
            format: Format::Json,
            ..CodegenOptions::default()
        },
    );
    let r = get(&f, "iot-json/src/Runtime/R.php");
    assert!(r.contains("// ── JSON codec"), "{r}");
    assert!(!r.contains("// ── CBOR codec"), "{r}");
}

#[test]
fn a_map_is_a_class_with_a_property_per_member() {
    let f = files("reading = { id: uint, ? note: tstr, tags: [* tstr], * tstr => int }");
    let c = get(&f, "iot-cbor/src/Reading.php");
    assert!(c.contains("declare(strict_types=1);"), "{c}");
    assert!(c.contains("namespace Iot;"), "{c}");
    assert!(c.contains("final class Reading"), "{c}");
    // Required members first, then those with a default.
    let id = c.find("public int $id,").expect("id");
    let note = c.find("public ?string $note = null,").expect("note");
    assert!(id < note, "{c}");
    assert!(
        c.contains("public static function encode(mixed $v): string"),
        "{c}"
    );
    assert!(
        c.contains("public static function decode(string $data): self"),
        "{c}"
    );
    // A map has only the members its schema gives it, or other entries.
    assert!(c.contains("public array $extra = []"), "{c}");
}

#[test]
fn literal_choices_are_backed_enums() {
    let f = files("level = \"low\" / \"high\"\ncode = 1 / 2 / 3\nmixed = \"a\" / 1 / tstr");
    let level = get(&f, "iot-cbor/src/Level.php");
    assert!(level.contains("enum Level: string"), "{level}");
    assert!(level.contains("case Low = \"low\";"), "{level}");
    let code = get(&f, "iot-cbor/src/Code.php");
    assert!(code.contains("enum Code: int"), "{code}");
    // Any other choice is a class with a kind and a value.
    let mixed = get(&f, "iot-cbor/src/Mixed_.php");
    assert!(mixed.contains("final class Mixed_"), "{mixed}");
    assert!(mixed.contains("public readonly string $kind"), "{mixed}");
}

#[test]
fn a_choice_reaches_its_named_alternatives_literals() {
    // The class decodes "red" through `color`, after its own literals.
    let f = files(
        "shape = circle / color / \"none\"\ncircle = { r: uint }\ncolor = \"red\" / \"blue\"",
    );
    let c = get(&f, "iot-cbor/src/Shape.php");
    let text = c.find("if ($item->k === 'text')").expect("text");
    let named = c.find("Color::fromRaw($item)").expect("named");
    assert!(text < named, "{c}");
}

#[test]
fn null_is_nil_and_an_optional_null_keeps_it() {
    let f = files("m = { id: uint, ? gone: nil, ? x: int / null, link: tstr / null }");
    let c = get(&f, "iot-cbor/src/M.php");
    assert!(c.contains("public ?Rt\\Nil $gone = null,"), "{c}");
    assert!(c.contains("public int|Rt\\Nil|null $x = null,"), "{c}");
    assert!(c.contains("public string|Rt\\Nil $link,"), "{c}");
    // A null that's there is kept for a member that may be null.
    assert!(c.contains("R::present($m, \"gone\", true)"), "{c}");
    assert!(c.contains("R::present($m, \"x\", true)"), "{c}");
}

#[test]
fn a_table_keyed_by_a_choice_is_a_list_of_pairs() {
    let f = files("claims = { * label => any }\nlabel = int / tstr\ncounts = { * tstr => uint }");
    let claims = get(&f, "iot-cbor/src/Claims.php");
    assert!(
        claims.contains("list<array{0: Label, 1: Rt\\Item}>"),
        "{claims}"
    );
    assert!(
        claims.contains("foreach ($v->entries as [$k, $x])"),
        "{claims}"
    );
    let counts = get(&f, "iot-cbor/src/Counts.php");
    assert!(counts.contains("array<string, int>"), "{counts}");
    // PHP makes a numeric string key an int: a text key is cast back.
    assert!(counts.contains("(string) $k"), "{counts}");
}

#[test]
fn constraints_are_checked() {
    let f = files(
        "s = { n: uint .le 10, t: tstr .size (1..4), id: tstr .regexp \"[a-z]+\", f: uint .bits flags }\nflags = &(a: 0, b: 3)",
    );
    let c = get(&f, "iot-cbor/src/S.php");
    assert!(c.contains("R::ule($v->n, 10)"), "{c}");
    assert!(
        c.contains("strlen($v->t) >= 1 && strlen($v->t) <= 4"),
        "{c}"
    );
    assert!(c.contains("preg_match("), "{c}");
    assert!(c.contains("\\\\A(?:[a-z]+)\\\\z"), "{c}");
    assert!(c.contains("($v->f & ~9) === 0"), "{c}");
}

#[test]
fn names() {
    assert_eq!(php_class("sensor-reading"), "SensorReading");
    assert_eq!(php_class("list"), "List_");
    assert_eq!(php_class("class"), "Class_");
    assert_eq!(php_class("rt"), "Rt_");
    // `R` is the runtime's class, which every generated file imports.
    assert_eq!(php_class("r"), "R_");
    assert_eq!(php_class("2nd"), "T2nd");
    assert_eq!(php_prop("sensor-type"), "sensorType");
    assert_eq!(php_prop("2nd"), "m2nd");
    assert_eq!(php_prop("this"), "this_");
    assert_eq!(php_namespace("iot-sensor", None), "IotSensor");
    assert_eq!(php_namespace("x", Some("acme.iot")), "Acme\\Iot");
}

#[test]
fn types_with_the_same_class_name_get_their_own() {
    // `eid` and the socket `$eid` would both be `Eid` (RFC 9171).
    let f = files("eid = $eid\n$eid /= [1, tstr]\n$eid /= [2, uint]");
    let paths: Vec<&str> = f.iter().map(|(p, _)| p.as_str()).collect();
    assert!(paths.contains(&"iot-cbor/src/Eid.php"), "{paths:?}");
    assert!(paths.contains(&"iot-cbor/src/Eid2.php"), "{paths:?}");
}

#[test]
fn tests_roundtrip_each_type() {
    let f = files("reading = { id: uint }\nlevel = \"low\" / \"high\"");
    let t = get(&f, "iot-cbor/tests/RoundtripTest.php");
    assert!(t.contains("namespace Iot\\Tests;"), "{t}");
    assert!(
        t.contains("final class RoundtripTest extends TestCase"),
        "{t}"
    );
    assert!(
        t.contains("public function testReadingRoundtripsDefaultValues(): void"),
        "{t}"
    );
    assert!(t.contains("\\Iot\\Level::Low"), "{t}");
}
