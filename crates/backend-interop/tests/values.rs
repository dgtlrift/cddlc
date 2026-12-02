//! Random values as code (dgtlrift/cddlc#281): a sampled value written as an
//! expression that builds it with the generated types, each choice as the
//! first alternative it validates as.

use std::path::PathBuf;

use backend_interop::values::{python, python_module};
use cddlc_ir::{IrModule, TypeRef};
use cddlc_validate::Value;

fn lower(src: &str) -> IrModule {
    let parsed = cddlc_parser::parse_cddl(src, PathBuf::from("v.cddl")).expect("parse");
    cddlc_ir::lower(&parsed.value, 16, 64)
        .expect("lower")
        .module
}

fn named(n: &str) -> TypeRef {
    TypeRef::Named(n.into())
}

const SCHEMA: &str =
    "step = { id: uint, ok: bool / result, ? note: tstr, ? gone: nil, * tstr => int }\n\
                      result = [code: int, ? text: tstr]\n\
                      shape = circle / \"none\" / uint\n\
                      circle = { r: float32 }\n\
                      steps = [* step]\n\
                      labels = { * tstr => uint }\n\
                      stamp = #6.1(uint)";

#[test]
fn maps_records_and_other_entries() {
    let m = lower(SCHEMA);
    let v = Value::Map(vec![
        (Value::Text("id".into()), Value::Uint(7)),
        (Value::Text("ok".into()), Value::Array(vec![Value::Int(-2)])),
        (Value::Text("gone".into()), Value::Null),
        (Value::Text("extra".into()), Value::Int(-1)),
    ]);
    let e = python(&m, &named("step"), &v).expect("writes");
    assert_eq!(
        e,
        "lib.Step(id=7, ok=lib.Result(code=-2), gone=True, extra={\"extra\": -1})"
    );
}

#[test]
fn choices_take_the_first_alternative_that_matches() {
    let m = lower(SCHEMA);
    let circle = Value::Map(vec![(Value::Text("r".into()), Value::SizedFloat(1.5, 32))]);
    assert_eq!(
        python(&m, &named("shape"), &circle).unwrap(),
        "lib.Shape.make_Circle(lib.Circle(r=1.5))"
    );
    assert_eq!(
        python(&m, &named("shape"), &Value::Text("none".into())).unwrap(),
        "lib.Shape.make_None()"
    );
    assert_eq!(
        python(&m, &named("shape"), &Value::Uint(3)).unwrap(),
        "lib.Shape.make_Uint(3)"
    );
}

#[test]
fn arrays_tables_tags_and_text() {
    let m = lower(SCHEMA);
    let t = Value::Map(vec![(Value::Text("é\"😀".into()), Value::Uint(1))]);
    assert_eq!(
        python(&m, &named("labels"), &t).unwrap(),
        "lib.Labels(entries={\"\\u00e9\\\"\\U0001f600\": 1})"
    );
    assert_eq!(
        python(&m, &named("steps"), &Value::Array(vec![])).unwrap(),
        "lib.Steps(items=[])"
    );
    assert_eq!(
        python(
            &m,
            &named("stamp"),
            &Value::Tag(1, Box::new(Value::Uint(5)))
        )
        .unwrap(),
        "lib.Stamp(value=5)"
    );
}

#[test]
fn a_module_of_values_by_type_and_seed() {
    let m = lower(SCHEMA);
    let values = vec![(
        "stamp".to_string(),
        9,
        Value::Tag(1, Box::new(Value::Uint(5))),
    )];
    let py = python_module(&m, &values, &["# header".to_string()]);
    assert!(py.contains("import v as lib"), "{py}");
    assert!(
        py.contains("VALUES[\"stamp\"].append((9, lambda: lib.Stamp(value=5)))"),
        "{py}"
    );
}
