//! Random values as code (dgtlrift/cddlc#281): a sampled value written as an
//! expression that builds it with the generated types, each choice as the
//! first alternative it validates as.

use std::path::PathBuf;

use backend_interop::values::{
    cpp_header, csharp, csharp_file, python, python_module, CppCtx, CsNames,
};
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

// ── C# ──

#[test]
fn csharp_objects_choices_and_collections() {
    let m = lower(SCHEMA);
    let n = CsNames::new(&m);
    let v = Value::Map(vec![
        (Value::Text("id".into()), Value::Uint(7)),
        (Value::Text("ok".into()), Value::Bool(true)),
        (Value::Text("gone".into()), Value::Null),
        (Value::Text("extra".into()), Value::Int(i64::MIN)),
    ]);
    assert_eq!(
        csharp(&m, &n, &named("step"), &v).unwrap(),
        "new global::V.Step { Id = 7UL, Ok = true, Gone = DBNull.Value, Extra = { [\"extra\"] = long.MinValue } }"
    );
    let circle = Value::Map(vec![(Value::Text("r".into()), Value::SizedFloat(1.5, 32))]);
    assert_eq!(
        csharp(&m, &n, &named("shape"), &circle).unwrap(),
        "new global::V.Shape.Circle(new global::V.Circle { R = 1.5f })"
    );
    assert_eq!(
        csharp(&m, &n, &named("shape"), &Value::Text("none".into())).unwrap(),
        "global::V.Shape.None.Instance"
    );
    let t = Value::Map(vec![(Value::Text("k".into()), Value::Uint(1))]);
    assert_eq!(
        csharp(&m, &n, &named("labels"), &t).unwrap(),
        "new global::V.Labels { Entries = { [\"k\"] = 1UL } }"
    );
    // A tagged alias takes its value in its constructor.
    assert_eq!(
        csharp(
            &m,
            &n,
            &named("stamp"),
            &Value::Tag(1, Box::new(Value::Uint(5)))
        )
        .unwrap(),
        "new global::V.Stamp(5UL)"
    );
}

#[test]
fn csharp_plain_alias_sets_its_value() {
    let m = lower("count = uint");
    let n = CsNames::new(&m);
    assert_eq!(
        csharp(&m, &n, &named("count"), &Value::Uint(3)).unwrap(),
        "new global::V.Count { Value = 3UL }"
    );
}

#[test]
fn csharp_file_lists_the_values() {
    let m = lower(SCHEMA);
    let values = vec![(
        "stamp".to_string(),
        9,
        Value::Tag(1, Box::new(Value::Uint(5))),
    )];
    let cs = csharp_file(&m, &values, &["// header".to_string()]);
    assert!(cs.contains("static class RefAppValues"), "{cs}");
    assert!(
        cs.contains("(\"stamp\", 9UL, () => new global::V.Stamp(5UL)),"),
        "{cs}"
    );
}

// ── C++ ──

fn cpp(m: &IrModule, ty: &str, v: &Value) -> String {
    let mut out = String::new();
    CppCtx::new(m, 16)
        .build(&mut out, "v", &named(ty), v)
        .expect("writes");
    out
}

#[test]
fn cpp_statements_fill_each_member() {
    let m = lower(SCHEMA);
    let v = Value::Map(vec![
        (Value::Text("id".into()), Value::Uint(7)),
        (
            Value::Text("ok".into()),
            Value::Array(vec![Value::Int(i64::MIN)]),
        ),
        (Value::Text("note".into()), Value::Text("a\0".into())),
        (Value::Text("gone".into()), Value::Null),
        (Value::Text("x".into()), Value::Int(-1)),
    ]);
    let s = cpp(&m, "step", &v);
    assert!(s.contains("v.id = UINT64_C(7);"), "{s}");
    assert!(
        s.contains("{ Result _t1{};\n_t1.code = INT64_MIN;\nv.ok = std::move(_t1); }"),
        "{s}"
    );
    assert!(
        s.contains("v.note.emplace();\n(*v.note) = std::string_view(\"\\141\\000\", 2);"),
        "{s}"
    );
    assert!(s.contains("v.gone = std::monostate{};"), "{s}");
    assert!(
        s.contains("v.extra[0].first = std::string_view(\"\\170\", 1);"),
        "{s}"
    );
    assert!(s.contains("v.extra_count = 1;"), "{s}");
}

#[test]
fn cpp_choices_arrays_and_boxes() {
    let m = lower(SCHEMA);
    assert_eq!(
        cpp(&m, "shape", &Value::Uint(3)),
        "v = Shape::make_Uint(UINT64_C(3));\n"
    );
    assert_eq!(
        cpp(&m, "shape", &Value::Text("none".into())),
        "v = Shape::make_None();\n"
    );
    assert_eq!(cpp(&m, "steps", &Value::Array(vec![])), "v.count = 0;\n");
    let r = lower("tree = { value: int, ? left: tree }");
    let leaf = Value::Map(vec![(Value::Text("value".into()), Value::Uint(1))]);
    let t = Value::Map(vec![
        (Value::Text("value".into()), Value::Uint(2)),
        (Value::Text("left".into()), leaf),
    ]);
    let s = cpp(&r, "tree", &t);
    assert!(s.contains("v.left = Box<Tree>(std::move(_t1)); }"), "{s}");
}

#[test]
fn cpp_header_lists_the_values() {
    let m = lower(SCHEMA);
    let values = vec![(
        "stamp".to_string(),
        9,
        Value::Tag(1, Box::new(Value::Uint(5))),
    )];
    let h = cpp_header(&m, &values, &["// header".to_string()], 16);
    assert!(
        h.contains("static const std::vector<std::string (*)()> RF_VALUES = {"),
        "{h}"
    );
    assert!(h.contains("Stamp v{};\n        v.value = UINT64_C(5);\n        return fill_one(v, \"stamp\", UINT64_C(9));"), "{h}");
}
