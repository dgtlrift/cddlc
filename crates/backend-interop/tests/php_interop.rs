//! PHP's interop pieces (dgtlrift/cddlc#172): the harness, the reference
//! application, and random values as PHP that builds them with the generated
//! classes.

use std::path::PathBuf;

use backend_interop::{generate, values, InteropLangs};
use cddlc_codegen::CodegenOptions;
use cddlc_ir::{lower, IrModule};
use cddlc_parser::parse_cddl;

const SRC: &str = "sensor-reading = { id: uint, ? note: tstr, level: level }\n\
                   level = \"low\" / \"high\"\n\
                   shape = circle / \"none\"\n\
                   circle = { r: uint }";

fn module() -> IrModule {
    let parsed = parse_cddl(SRC, PathBuf::from("iot.cddl")).expect("parse");
    lower(&parsed.value, 16, 64).expect("lower").module
}

fn files() -> Vec<(String, String)> {
    generate(
        &module(),
        &InteropLangs {
            php: true,
            ..Default::default()
        },
        &CodegenOptions::default(),
    )
    .into_iter()
    .map(|f| (f.path, f.content))
    .collect()
}

fn get<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    &files
        .iter()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| panic!("{path}"))
        .1
}

#[test]
fn the_harness_decodes_checks_and_reencodes() {
    let f = files();
    let h = get(&f, "iot-interop/php/InteropTest.php");
    assert!(h.contains("namespace Iot\\Tests;"), "{h}");
    assert!(
        h.contains("final class InteropTest extends TestCase"),
        "{h}"
    );
    assert!(
        h.contains("$got = \\Iot\\SensorReading::decode(hex2bin('"),
        "{h}"
    );
    assert!(h.contains("$this->assertSame(0, $got->id);"), "{h}");
    assert!(
        h.contains("bin2hex(\\Iot\\SensorReading::encode($got))"),
        "{h}"
    );
    // A backed enum's case by name, a class choice by kind.
    assert!(h.contains("$this->assertSame(\"Low\", $got->name);"), "{h}");
    assert!(
        h.contains("$this->assertSame(\"None\", $got->kind);"),
        "{h}"
    );
}

#[test]
fn the_reference_application_knows_every_type() {
    let f = files();
    let app = get(&f, "iot-interop/php/refapp.php");
    assert!(app.starts_with("#!/usr/bin/env php\n<?php"), "{app}");
    assert!(
        app.contains("require __DIR__ . '/vendor/autoload.php';"),
        "{app}"
    );
    for (cddl, class) in [
        ("sensor-reading", "SensorReading"),
        ("level", "Level"),
        ("shape", "Shape"),
        ("circle", "Circle"),
    ] {
        assert!(
            app.contains(&format!("\"{cddl}\" => \\Iot\\{class}::class,")),
            "{cddl}: {app}"
        );
    }
    for cmd in ["'types'", "'decode'", "'roundtrip'", "'batch'", "'fill'"] {
        assert!(app.contains(cmd), "{cmd}: {app}");
    }
    assert!(app.contains("'language' => 'php'"), "{app}");
}

#[test]
fn random_values_build_with_the_generated_classes() {
    use cddlc_validate::Value;
    let m = module();
    let values = vec![
        (
            "sensor-reading".to_string(),
            7,
            Value::Map(vec![
                (Value::Text("id".into()), Value::Uint(u64::MAX)),
                (Value::Text("level".into()), Value::Text("high".into())),
            ]),
        ),
        (
            "shape".to_string(),
            8,
            Value::Map(vec![(Value::Text("r".into()), Value::Uint(2))]),
        ),
        ("shape".to_string(), 9, Value::Text("none".into())),
    ];
    let php = values::php_file(&m, None, &values, &["// header".into()]);
    assert!(php.starts_with("<?php\n\n// header\n"), "{php}");
    assert!(php.contains("use Iot\\Runtime as Rt;"), "{php}");
    // A uint above PHP_INT_MAX is its 64-bit pattern.
    assert!(
        php.contains(
            "[7, static fn () => new \\Iot\\SensorReading(id: -1, level: \\Iot\\Level::High)],"
        ),
        "{php}"
    );
    assert!(
        php.contains("[8, static fn () => \\Iot\\Shape::circle(new \\Iot\\Circle(r: 2))],"),
        "{php}"
    );
    assert!(
        php.contains("[9, static fn () => \\Iot\\Shape::none()],"),
        "{php}"
    );
}
