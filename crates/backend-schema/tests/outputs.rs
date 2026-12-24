//! The shape of the JSON Schema and Zod outputs (dgtlrift/cddlc#117).

use std::path::PathBuf;

use backend_schema::{JsonSchemaBackend, ZodBackend};
use cddlc_codegen::{Backend, CodegenOptions};
use cddlc_ir::lower;
use cddlc_parser::parse_cddl;

const SRC: &str = r#"
reading = { id: uint, ? note: tstr .size (1..8), kind: kind, * tstr => int }
kind = "temp" / "humidity"
level = 1 / 2 / "max"
pair = [x: int, ? y: int]
blob = bstr .size 3
code = tstr .regexp "[a-z]+"
node = { name: tstr, ? next: node }
counts = { * uint => float }
"#;

fn files(backend: &dyn Backend) -> Vec<(String, String)> {
    let parsed = parse_cddl(SRC, PathBuf::from("demo.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    backend
        .generate(&m, &CodegenOptions::default())
        .expect("generate")
        .files
        .into_iter()
        .map(|f| (f.path, f.content))
        .collect()
}

fn json_schema() -> serde_json::Value {
    let f = files(&JsonSchemaBackend);
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].0, "demo.schema.json");
    serde_json::from_str(&f[0].1).expect("valid JSON")
}

#[test]
fn json_schema_document() {
    let s = json_schema();
    assert_eq!(s["$schema"], "https://json-schema.org/draft/2020-12/schema");
    assert_eq!(s["$ref"], "#/$defs/reading");
    let r = &s["$defs"]["reading"];
    assert_eq!(r["type"], "object");
    assert_eq!(r["required"], serde_json::json!(["id", "kind"]));
    assert_eq!(r["properties"]["id"]["minimum"], 0);
    assert_eq!(r["properties"]["note"]["maxLength"], 8);
    assert_eq!(r["properties"]["kind"]["$ref"], "#/$defs/kind");
    // Other entries: their values' type.
    assert_eq!(r["additionalProperties"]["type"], "integer");
    assert_eq!(
        s["$defs"]["kind"]["enum"],
        serde_json::json!(["temp", "humidity"])
    );
    assert_eq!(
        s["$defs"]["level"]["enum"],
        serde_json::json!([1, 2, "max"])
    );
    // A record: an array of its members, the optional last.
    let p = &s["$defs"]["pair"];
    assert_eq!(
        (p["minItems"].as_u64(), p["maxItems"].as_u64()),
        (Some(1), Some(2))
    );
    assert_eq!(p["prefixItems"].as_array().unwrap().len(), 2);
    // A byte string is base64url text: 3 bytes are 4 characters.
    let b = &s["$defs"]["blob"];
    assert_eq!(b["contentEncoding"], "base64url");
    assert_eq!(
        (b["minLength"].as_u64(), b["maxLength"].as_u64()),
        (Some(4), Some(4))
    );
    // A .regexp matches the whole text.
    assert_eq!(s["$defs"]["code"]["pattern"], "^(?:[a-z]+)$");
    // A recursive type refers to itself.
    assert_eq!(
        s["$defs"]["node"]["properties"]["next"]["$ref"],
        "#/$defs/node"
    );
    // An integer key is its decimal text.
    assert_eq!(
        s["$defs"]["counts"]["propertyNames"]["pattern"],
        "^(0|[1-9][0-9]*)$"
    );
}

#[test]
fn zod_package() {
    let f = files(&ZodBackend);
    let paths: Vec<&str> = f.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "demo-zod/package.json",
            "demo-zod/tsconfig.json",
            "demo-zod/src/demo.ts",
            "demo-zod/tests/samples.test.ts",
            "demo-zod/.prettierignore"
        ]
    );
    let ts = &f[2].1;
    assert!(ts.contains("import { z } from \"zod\";"), "{ts}");
    assert!(
        ts.contains("export const Reading = z.object({ \"id\": z.number().int().nonnegative(), \"note\": z.string().min(1).max(8).optional(), \"kind\": z.lazy(() => Kind) }).catchall(z.number().int());"),
        "{ts}"
    );
    assert!(
        ts.contains("export type Reading = z.infer<typeof Reading>;"),
        "{ts}"
    );
    assert!(
        ts.contains("export const Kind = z.enum([\"temp\", \"humidity\"]);"),
        "{ts}"
    );
    assert!(
        ts.contains(
            "export const Level = z.union([z.literal(1), z.literal(2), z.literal(\"max\")]);"
        ),
        "{ts}"
    );
    assert!(
        ts.contains("export const Pair = z.union([z.tuple([z.number().int()]), z.tuple([z.number().int(), z.number().int()])]);"),
        "{ts}"
    );
    assert!(
        ts.contains("z.string().regex(new RegExp(\"^(?:[a-z]+)$\"))"),
        "{ts}"
    );
    // A type that contains itself is lazy, and its type isn't inferred.
    assert!(
        ts.contains("export const Node: z.ZodTypeAny = z.lazy(() => z.object("),
        "{ts}"
    );
    let tests = &f[3].1;
    assert!(tests.contains("S.Reading.parse(JSON.parse("), "{tests}");
    assert!(
        tests.contains("assert.throws(() => S.Reading.parse(\"not a reading\"));"),
        "{tests}"
    );
    let pkg: serde_json::Value = serde_json::from_str(&f[0].1).expect("package.json");
    assert!(pkg["dependencies"]["zod"].is_string());
}

/// An empty array (`[]`) has no `prefixItems`: JSON Schema wants that
/// list non-empty. `items: false` keeps it empty (dgtlrift/cddlc#437).
#[test]
fn json_schema_empty_array() {
    let parsed = parse_cddl("e = []\n", PathBuf::from("e.cddl")).expect("parse");
    let m = lower(&parsed.value, 16, 64).expect("lower").module;
    let out = JsonSchemaBackend
        .generate(&m, &CodegenOptions::default())
        .expect("generate");
    let s: serde_json::Value = serde_json::from_str(&out.files[0].content).expect("valid JSON");
    let e = &s["$defs"]["e"];
    assert_eq!(e["type"], "array", "{e}");
    assert!(e.get("prefixItems").is_none(), "{e}");
    assert_eq!(e["items"], false, "{e}");
}
