# cddlc

A compiler for [CDDL](https://www.rfc-editor.org/rfc/rfc8610) (RFC 8610), the schema
language of CBOR protocols such as COSE, CWT, SUIT and WebDriver BiDi. From one schema it
generates typed encoders, decoders and validators, with round-trip tests, for Rust, C, C++,
C#, TypeScript, Python, Dart, Go, Java, Lua, PHP and Swift, in CBOR or JSON, plus JSON Schema and
Zod for a schema's JSON form.

This crate is both the `cddlc` command and a library for using it from a program or a
`build.rs`. The full documentation, the supported CDDL and what each language generates are
in the [project README](https://github.com/dgtlrift/cddlc#readme).

## The command

```sh
cargo install cddlc
cddlc generate sensor.cddl --lang rust -o generated/
cddlc generate sensor.cddl --lang python --format json -o generated/
cddlc validate --cddl sensor.cddl --cbor reading.cbor
cddlc sample --cddl sensor.cddl
```

Static Linux binaries are on the [releases page](https://github.com/dgtlrift/cddlc/releases).

## From a `build.rs`

```toml
[dependencies]
minicbor = { version = "2.3", features = ["derive", "alloc"] }

[build-dependencies]
cddlc = { version = "1.4", default-features = false, features = ["rust"] }
```

```rust,ignore
// build.rs
fn main() {
    cddlc::Build::new()
        .file("schema/sensor.cddl")
        .generate()
        .expect("cddlc");
}
```

```rust,ignore
// src/lib.rs (generated: not every type is used, so allow that)
#[allow(dead_code, unused_imports)]
mod sensor {
    include!(concat!(env!("OUT_DIR"), "/sensor.rs"));
}

let bytes = minicbor::to_vec(&sensor::Reading { id: 7, temp: 21.5 })?;
let back: sensor::Reading = minicbor::decode(&bytes)?;
```

`Build` writes one Rust module, named after the first file, into `OUT_DIR`, and tells cargo
to rerun when that file or anything it imports changes. It reads `; @import` and the
`;# import` / `;# include` directives of
[draft-ietf-cbor-cddl-modules](https://datatracker.ietf.org/doc/draft-ietf-cbor-cddl-modules/),
with the CDDL of 27 published RFCs built in (`;# import rfc9052` for COSE). Its options are
`cddlc generate`'s:

```rust,ignore
cddlc::Build::new()
    .file("schema/sensor.cddl")
    .include_dir("schema/common")
    .format(cddlc::Format::Json)            // serde, serde_json and base64 instead of minicbor
    .no_std(true)                           // with heapless, no allocator
    .options(|o| o.dcbor = true)            // anything else CodegenOptions holds
    .generate()?;
```

The [build.rs guide](https://github.com/dgtlrift/cddlc/blob/main/docs/build-rs.md) covers what
regenerates when, code for other languages from the same schema, and the `.gitignore` entries
for generated files.

`.lang(...)` generates another language instead, written as `cddlc generate` writes it,
for a Rust project that ships a TypeScript or Python package too.

## As a library

```rust,ignore
let loaded = cddlc::load(&["sensor.cddl"], &[])?;      // the schema's IR, warnings, files read
let opts = cddlc::CodegenOptions { lang: cddlc::Language::Go, ..Default::default() };
for file in cddlc::generate(&loaded.module, &opts)? {
    println!("{}: {} bytes", file.path, file.content.len());
}
```

## Features

Each language is a Cargo feature (dgtlrift/cddlc#333), so a `build.rs` or an `xtask`
compiles only the backends it uses:

| Feature | Brings in |
|---|---|
| `rust`, `c`, `cpp`, `csharp`, `nodejs`, `python`, `dart`, `go`, `java`, `lua`, `php`, `swift` | that language's backend |
| `schema` | JSON Schema and Zod |
| `all-languages` | all of the above |
| `cli` | the `cddlc` command, with `validate`, `sample` and the interop suites, and every language |

The defaults are `cli` and `all-languages`, so `cargo install cddlc` and a plain
`cddlc = "1.4"` are as before. Asking for a language whose feature is off is an error naming
the feature ("cddlc was built without the `nodejs` feature"); `cddlc::feature(lang)` names it.

The parser, the IR and each backend are crates of their own (`cddlc-parser`, `cddlc-ir`,
`cddlc-codegen`, `cddlc-backend-*`), all released together with the same version.

## License

MIT OR Apache-2.0
