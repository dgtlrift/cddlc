# cddlc — CDDL Compiler and Code Generator

`cddlc` parses [RFC 8610 CDDL](https://www.rfc-editor.org/rfc/rfc8610) schema files and generates
serialization/deserialization code for multiple target languages.  A single `.cddl` schema
produces a ready-to-build library — with types, encode/decode logic, and roundtrip tests — for
Rust, C, C++, C#, Node.js/TypeScript, Python, Dart, Go, Java (SE or Jakarta EE), Lua, PHP and Swift.

## Why cddlc?

CDDL (Concise Data Definition Language) is the schema language for CBOR-based protocols
(CoAP, COSE, CWT, and others).  Writing serialization boilerplate by hand across ten languages
is error-prone and hard to keep in sync.  `cddlc` turns the authoritative schema into the
implementation: change the schema, regenerate, done.

---

## Architecture

The tool is a Rust workspace of independent crates organised as a classic compiler pipeline.

```mermaid
flowchart TD
    A["📄 .cddl source files\n(entry points + imports)"]
    B["cddlc-parser\n────────────────\nTokenise → parse RFC 8610\nExtract @pragma comments\n→ CddlModule (AST)"]
    C["cddlc-ir\n────────────────\nResolve names\nMonomorphise generics\nLower constraints\nTopological sort\n→ IrModule (typed IR)"]
    D["cddlc-codegen\n────────────────\nBackend trait\nShared emit utilities\n(IndentWriter, name‑mangling,\nprimitive maps, constraint helpers)"]
    E1["backend-rust\nCargo.toml + lib.rs + tests"]
    E2["backend-c\nCMakeLists + .h + .c + tests"]
    E3["backend-cpp\nCMakeLists + .hpp + .cpp + tests"]
    E4["backend-csharp\nlibrary + xUnit tests + .sln"]
    E5["backend-nodejs\npackage.json + .ts + Jest tests"]
    E6["backend-python\npyproject.toml + .py + pytest tests"]
    E7["backend-dart\npubspec.yaml + .dart + tests"]
    E9["backend-go\ngo.mod + .go + go test tests"]
    E10["backend-java\npom.xml + .java + JUnit tests\n(Java SE or Jakarta EE)"]
    E11["backend-lua\nrockspec + .lua + busted specs"]
    E12["backend-php\ncomposer.json + .php + PHPUnit tests"]
    E13["backend-swift\nPackage.swift + .swift + XCTest tests"]
    E8["backend-interop\nvectors.json + per-language\ninterop harnesses"]
    F["cddlc\nCLI and library (build.rs)\nImport resolution\nCycle detection\n→ drives the pipeline"]
    G["backend-buildtest\nReference schemas\nBuild validation harness"]

    A --> F
    F --> B
    B --> C
    C --> D
    D --> E1 & E2 & E3 & E4 & E5 & E6 & E7 & E9 & E10 & E11 & E12 & E13 & E8
    E1 & E2 & E3 & E4 & E5 & E6 & E7 & E9 & E10 & E11 --> G
```

### Crate responsibilities

Every crate is in this repository under `crates/`. Until 1.1.0 each was a submodule in its own repository; those repositories keep their history but are no longer developed.

| Crate | Role |
|---|---|
| [`cddlc-parser`](crates/cddlc-parser) | RFC 8610 grammar → AST; pragma extraction |
| [`cddlc-ir`](crates/cddlc-ir) | Name resolution, generic monomorphisation, constraint lowering, topo-sort → typed IR |
| [`cddlc-codegen`](crates/cddlc-codegen) | `Backend` trait + shared emit utilities used by all backends |
| [`cddlc`](crates/cddlc) | The `cddlc` command, and the library for programs and `build.rs` (`cddlc::Build`, `load`, `generate`); module loading with cycle detection |
| [`backend-rust`](crates/backend-rust) | Rust + minicbor / ciborium (with `#![no_std]` support) |
| [`backend-c`](crates/backend-c) | ANSI C + nanocbor / tinycbor / zcbor |
| [`backend-cpp`](crates/backend-cpp) | C++17 + nanocbor (wraps the C runtime) |
| [`backend-csharp`](crates/backend-csharp) | C# / .NET 8 + `System.Formats.Cbor` |
| [`backend-nodejs`](crates/backend-nodejs) | TypeScript 5 ESM + cborg (CBOR) or `node:buffer` (JSON) |
| [`backend-python`](crates/backend-python) | Python 3 dataclasses + cbor2 / json |
| [`backend-dart`](crates/backend-dart) | Dart 3 / Flutter + cbor ^6 (CBOR) or `dart:convert` (JSON) |
| [`backend-go`](crates/backend-go) | Go 1.21+ + fxamacker/cbor (CBOR) or `encoding/json` (JSON) |
| [`backend-java`](crates/backend-java) | Java 17 records; CBOR with no library, JSON with Jackson; Jakarta EE adds Bean Validation, and JSON-P / JSON-B for JSON |
| [`backend-lua`](crates/backend-lua) | Lua 5.3+ with an embedded pure-Lua CBOR / JSON codec (no dependencies) |
| [`backend-php`](crates/backend-php) | PHP 8.1+ Composer package with its own CBOR / JSON codec (no dependencies) and PHPUnit tests |
| [`backend-swift`](crates/backend-swift) | Swift 5.9+ SwiftPM package with its own CBOR / JSON codec (no dependencies, no Foundation) and XCTest tests |
| [`backend-schema`](crates/backend-schema) | The JSON side of a schema as a JSON Schema (draft 2020-12) file, or as Zod schemas for TypeScript |
| [`backend-interop`](crates/backend-interop) | Canonical CBOR test vectors + per-language decode/roundtrip harnesses |
| [`backend-buildtest`](crates/backend-buildtest) | Reference schemas; build validation tests (invoke real toolchains) |

Every crate but `backend-buildtest` is published to crates.io with the workspace's version,
the backends as `cddlc-backend-<lang>` (their library names stay `backend_<lang>`).

---

## Quick Start

### Install with cargo

```bash
cargo install cddlc
```

Static x86-64 Linux binaries are on the [releases page](https://github.com/dgtlrift/cddlc/releases).

### Generate from a `build.rs`

The `cddlc` crate is also a library. In a `build.rs`, `cddlc::Build` generates a Rust module
into `OUT_DIR` and reruns when the schema or anything it imports changes:

```rust
// build.rs  ([build-dependencies] cddlc = { version = "1.4", default-features = false, features = ["rust"] };
//            [dependencies] minicbor = { version = "2.3", features = ["derive", "alloc"] })
fn main() {
    cddlc::Build::new().file("schema/sensor.cddl").generate().expect("cddlc");
}

// src/lib.rs (generated: not every type is used, so allow that)
#[allow(dead_code, unused_imports)]
mod sensor {
    include!(concat!(env!("OUT_DIR"), "/sensor.rs"));
}
```

The module needs no features in the crate that includes it: its `std` or `no_std` (`.no_std(true)`)
form, and its decode errors (which need a heap, so only with std), are settled when it's
generated.

`cddlc::load` and `cddlc::generate` do the same in memory, for any language; see
[`crates/cddlc`](crates/cddlc/README.md). [docs/build-rs.md](docs/build-rs.md) is a guide for
integrators: what regenerates when, generating code for other languages from the same schema,
and the `.gitignore` entries that keep the generated files out of version control.

Each language is a Cargo feature of the `cddlc` crate (`rust`, `nodejs`, `python`, ...,
`schema` for JSON Schema and Zod), so a build script compiles only the backends it uses;
the defaults, `cli` and `all-languages`, give the command and every language (#333).

### Build from source

```bash
git clone https://github.com/dgtlrift/cddlc
cd cddlc
cargo build --release
# binary at: ./target/release/cddlc
```

### Generate a Rust library

```bash
cddlc generate my_schema.cddl --lang rust --output generated/
```

### Generate for other languages

```bash
cddlc generate my_schema.cddl --lang c        --output generated/
cddlc generate my_schema.cddl --lang cpp      --output generated/
cddlc generate my_schema.cddl --lang csharp   --output generated/
cddlc generate my_schema.cddl --lang nodejs   --output generated/
cddlc generate my_schema.cddl --lang python   --output generated/
cddlc generate my_schema.cddl --lang dart     --output generated/
cddlc generate my_schema.cddl --lang go       --output generated/
cddlc generate my_schema.cddl --lang java     --output generated/
cddlc generate my_schema.cddl --lang java --java-flavor ee --output generated/   # Jakarta EE
cddlc generate my_schema.cddl --lang lua      --output generated/
cddlc generate my_schema.cddl --lang php      --output generated/
cddlc generate my_schema.cddl --lang swift    --output generated/
cddlc generate my_schema.cddl --lang zod          --output generated/   # Zod schemas (TypeScript)
cddlc generate my_schema.cddl --lang json-schema  --output generated/   # JSON Schema, draft 2020-12
```

Python's module is the schema's name in snake_case (`my_schema.py`). When that's the name of a
standard module or a package the code imports (`re.cddl`, `json.cddl`, `cbor2.cddl`), it's
`re_cddl.py` instead, so it doesn't hide that module.

[`examples/swift-ios`](examples/swift-ios) is an iOS app built on the Swift package, to start
your own from.

[`examples/coap`](examples/coap) has CoAP reference applications: a device service and client
per language (Java, Python, Go, C, C++, C# and Rust so far) exchanging SenML and a configuration map over UDP, TCP, DTLS and TLS,
with mutual authentication. `examples/coap/run.sh` runs them in one process, between processes,
and with other machines (`CDDLC_TEST_HOSTS`).

### JSON Schema and Zod

`--lang json-schema` and `--lang zod` describe a schema's JSON form, for the tools that work with
JSON rather than with a codec:

- **JSON Schema** (draft 2020-12): one file, `<module>.schema.json`, with a `$defs` entry per
  type, under its CDDL name, and the root type as the schema itself. Any JSON Schema validator,
  form builder or documentation generator can use it.
- **Zod**: a TypeScript package, `<module>-zod/`, with a Zod schema and an inferred type for each
  type (`SensorReading.parse(JSON.parse(text))`), and tests that parse sample values of each type.

Both use the JSON mapping the other backends use: a byte string is base64url text without
padding, an integer map key is its decimal text, a record is an array, and JSON has no tags. A map
with other entries allows those (`additionalProperties`, `.catchall`); one without doesn't. What
JSON Schema or Zod can't express is described as closely as it can be and noted: a record with an
optional member before a required one, or a repeated group in an array, is checked by length only;
`.bits`, `.cbor` and the text encodings aren't checked. Text `.size` counts characters there
rather than UTF-8 bytes, the same for ASCII. Every sample value of every reference and published
schema that `cddlc validate` accepts is valid against its JSON Schema
(`crates/backend-schema/tests/json_schema_samples.rs`).

### JSON instead of CBOR

```bash
cddlc generate my_schema.cddl --lang python --format json --output generated/
```

### Validate JSON, CBOR, diagnostic notation or CSV against a schema

```bash
cddlc validate --cddl my_schema.cddl --json instance.json
cddlc validate --cddl my_schema.cddl --cbor instance.cbor
cddlc validate --cddl my_schema.cddl --edn instance.edn     # {1: h'01', 2: "x"}
cddlc validate --cddl my_schema.cddl --csv table.csv --csv-header --csv-numbers
cddlc validate --cddl my_schema.cddl --type sensor-reading --json a.json --json b.json
```

CBOR is read strictly (RFC 8949): `undefined` is not `null`, a float has the width it was
encoded at (`float16`, `float32` and `float64` each require theirs), and a map with a duplicate key
or bytes after the data item doesn't decode. Prints `OK`/`FAIL` per input file, with per-field diagnostics on failure
(`readings[3].value: expected float32, found text`), and exits non-zero if
any file fails to validate. `--type` selects which schema rule to validate
against; it defaults to the schema's root type (the first rule declared in
the file, per RFC 8610). See [Known Gaps](#known-gaps-and-future-enhancements)
for current validator limitations.

A text string never matches `bstr` in CBOR, and an integer never matches a float type there: those
stand-ins (base64url text for bytes, an integer for a float) are for JSON, which has neither.

`--edn` (or `--diag`) reads CBOR diagnostic notation (RFC 8949 §8, draft-ietf-cbor-edn-literals)
and checks it as CBOR: a tagged type needs its tag, and a float with an encoding indicator (`1.5_2`)
has that width, while one without matches any float type. It reads integers in every base, floats
(hexadecimal too), `h''`, `b64''`, `b32''`, `h32''` and `''` byte strings, strings side by side
or streamed (`(_ ...)`), indefinite-length arrays and maps, tags, `simple(N)`, embedded CBOR
(`<<...>>`) and `/ ... /` and `#` comments. A decode error gives its line and column.

`--csv` reads a CSV file (RFC 4180, a line ending in LF or CRLF) into the data model of
draft-bormann-cbor-cddl-csv: an array of rows, each an array of fields, each field text, so
`[?header, *record]` describes it. `--csv-header` leaves the first row out (anweiss/cddl's flag of
that name), and `--csv-numbers` makes an unquoted field that's a JSON number (`42`, `-1.5e3`) that
number, the translation the draft leaves to the application. CSV is checked as JSON is.

### Print an example value

```bash
cddlc sample --cddl my_schema.cddl --type sensor-reading                 # JSON
cddlc sample --cddl my_schema.cddl --type sensor-reading --format diag   # CBOR diagnostic notation
cddlc sample --cddl my_schema.cddl --format cbor -o reading.cbor         # binary CBOR
cddlc sample --cddl my_schema.cddl --seed 7 --count 100 --format cbor -o random.cbor
                                                    # 100 random values, as a CBOR sequence
```

With `--seed`, the value is random: any alternative of a choice, optional members
there or not, repeat counts past the minimum, and numbers and text at their edges
(the largest and smallest of a width, empty and long text, non-ASCII). The same
seed gives the same value, and `--count N` gives the values of seeds N, N+1, ...,
for testing generated code with data no one chose (dgtlrift/cddlc#281).

```json
{
  "id": 1,
  "kind": "temp",
  "note": "text",
  "key": "AAA"
}
```

The example uses the schema's literals and `.default`s, and the smallest size or count and the
value nearest zero that its constraints allow. A `.regexp`'s text is built from its pattern, in
ASCII where the pattern allows it. It includes optional members (`--minimal` leaves them out), and a
recursive type ends at a few levels. The example is checked with `validate` before it is written:
one that doesn't validate (a `.regexp` with a `.size` it can't meet) is still written, with a
warning listing why, and a non-zero exit.

`validate` matches a `.regexp` against the whole text, as RFC 8610 §3.8.3 says: `tstr .regexp
"[a-z]+"` doesn't accept `"a1b"`. The generated code checks `.regexp` the same way, in every
language: Rust, C and Lua on a table cddlc builds from the pattern with `validate`'s own engine,
the others with their own regular expressions (dgtlrift/cddlc#351).

---

## CLI Reference

`cddlc` has four subcommands: `generate` (compile a schema to target-language
code), `validate` (check JSON/CBOR data against a schema), `sample` (print an
example value of a schema type) and `flatten` (print a schema as basic CDDL, its
imports carried out).

```
cddlc <COMMAND>

Commands:
  generate    Generate serialization/deserialization code for a target language
  validate    Validate JSON/CBOR documents against a CDDL schema
  sample      Print an example value of a schema type, as JSON, CBOR or diagnostic notation
  flatten     Print the schema as basic CDDL, its imports and `;# import` / `;# include`
              directives carried out (draft-ietf-cbor-cddl-modules)
```

`generate`, `validate`, `sample` and `flatten` also take the module directives on the command
line (draft-ietf-cbor-cddl-modules §2.7), and then need no file:

```
      --import <[NS=]MODULE>   As `;# import MODULE [as NS]` (repeatable)
      --include <[NS=]MODULE>  As `;# include MODULE [as NS]` (repeatable)
      --start <RULE>           The root rule: first, and referred to, so --import brings it in
```

### `cddlc generate`

```
cddlc generate [OPTIONS] <INPUT>...

Arguments:
  <INPUT>...    One or more .cddl source files (entry points)

Options:
  -l, --lang <LANG>               Target language [default: rust]
                                  [values: rust, c, cpp, csharp, nodejs, python, dart, go, java, lua, php, swift, zod, json-schema]
  -o, --output <DIR>              Output directory [default: ./generated]
      --format <FMT>              Serialization format [default: cbor]
                                  [values: cbor, json]
  -r, --runtime <NAME>            CBOR runtime library [default: minicbor]
                                  rust:  minicbor | ciborium | cbor4ii
                                  c/cpp: tinycbor | nanocbor | zcbor
      --alloc <STRATEGY>          Allocation strategy [default: arena]
                                  [values: stack, arena, heap]
      --no-std                    Rust only: emit #![no_std] + heapless collections
      --dcbor                     Emit deterministic (dCBOR, RFC 8949 §4.2) encoding
      --java-flavor <FLAVOR>      Java: se, or ee for Jakarta EE [default: se]
      --depth-limit <N>           Max decoder nesting depth [default: 16]
      --max-array <N>             Capacity for unbounded sequences [* T] [default: 16]
      --max-str <N>               Capacity for unbounded strings [default: 64]
      --namespace <NS>            Namespace/module prefix for emitted symbols
      --include-dir <DIR>         Additional search path for @import (repeatable)
      --interop                   Generate cross-language interop test vectors
      --interop-langs <LIST>      Comma-separated list of interop harness languages
                                  [default: rust,c,cpp,csharp,nodejs,python,go,java,lua,php,swift]
      --dry-run                   Parse and analyse only; do not write files
      --no-source-comments        Leave each item's CDDL source line out of its docs
      --debug-parse               Print rich parse diagnostics (also: CDDLC_TRACE=1)
  -v, --verbose                   Print resolved types, warnings, file paths
```

### `cddlc validate`

```
cddlc validate [OPTIONS] --cddl <FILE>

Options:
      --cddl <FILE>          CDDL schema entry point
      --type <NAME>          Type to validate against [default: schema's root rule]
      --json <FILE>          JSON document to validate (repeatable)
      --cbor <FILE>          CBOR document to validate (repeatable)
      --edn <FILE>           CBOR diagnostic notation to validate, as CBOR (repeatable; alias --diag)
      --csv <FILE>           CSV file to validate: rows of text fields (repeatable)
      --csv-header           The CSV files' first row is a header: leave it out
      --csv-numbers          An unquoted CSV field that's a JSON number is that number
      --include-dir <DIR>    Additional search path for @import (repeatable)
      --debug-parse          Print rich parse diagnostics (also: CDDLC_TRACE=1)
  -v, --verbose               Verbose output
```

### `cddlc sample`

```
cddlc sample [OPTIONS] --cddl <FILE>

Options:
      --cddl <FILE>          CDDL schema entry point
      --type <NAME>          Type to give an example of [default: schema's root rule]
      --format <FORMAT>      json, cbor (binary) or diag (CBOR diagnostic notation) [default: json]
  -o, --output <FILE>        Write to FILE instead of standard output
      --minimal              Leave out optional members; repeated ones get their minimum count
      --seed <N>             A random value from this seed; the same seed gives the same value
      --count <N>            How many values, from seeds N, N+1, ... (a CBOR sequence, or one
                             per line for json and diag); a value that doesn't validate is left out
      --include-dir <DIR>    Additional search path for @import (repeatable)
      --debug-parse          Print rich parse diagnostics (also: CDDLC_TRACE=1)
  -v, --verbose              Verbose output
```

---

## Comments, sources and headers

**Comments document the code** (dgtlrift/cddlc#8). A CDDL comment becomes a doc comment in every backend, in its own style (`///`, `/** */`, `/* */`, `#`, C#'s `<summary>`):
- **The lines directly above a rule** document its type, and **the lines directly above a member** document its field.
- **A comment on the line a rule or member ends on** documents it too.
- **A blank line cuts a comment off,** so file headers and section dividers document nothing.
- **`@doc "text"`** works above a rule or a member, and above a rule it replaces the comments.

```cddl
; A reading from one sensor.
reading = {
  id: uint,          ; the sensor's id
  ; The value, in degrees Celsius.
  celsius: float64,
}
```

**Each item names its source** (dgtlrift/cddlc#9). Every type and field's documentation ends with `cddl: <file>:<line>: <text>`: the CDDL line it was generated from, the path relative to where `cddlc` runs. `--no-source-comments` leaves it out.

**Each file names its cddlc and its source** (dgtlrift/cddlc#10). Every generated file (sources, headers, tests, build manifests and project files) opens with a header in that file's comment syntax:

```
// @generated by cddlc — do not edit manually
// cddlc v1.2.0 (<commit>[-dirty])
// branch <branch>, <remote>
// source <input> (sha256 <hash>, <size> bytes)
//
// <the schema's boilerplate>
```

- **One `source` line per input file,** with its path as given on the command line, and the SHA-256 and size of its contents.
- **The release** is the tag of the commit cddlc was built from, else `v` and the crate version. The commit, branch and remote come from the checkout it was built in: `unknown` outside one, or set with `CDDLC_BUILD_RELEASE`, `_COMMIT`, `_BRANCH` and `_REMOTE`. `cddlc --version` prints the same. With `CDDLC_REPRODUCIBLE=1` in the environment they are `<commit>`, `<branch>` and `<remote>`, so any build of the same release writes the same bytes (what `scripts/snapshot.sh` compares across platforms).
- **No timestamp,** so the output depends only on the inputs and the cddlc.

**The schema's boilerplate is carried over.** The comment block at the top of a `.cddl` file (a copyright or license notice, say) is repeated below the header in every generated file, with the `;` replaced by the target's comment syntax:

| CDDL | C | C++, C#, Go, Java, Rust, TypeScript, Dart, PHP, Swift | Python, CMake, TOML, YAML | Lua | XML (`pom.xml`, `.csproj`, `phpunit.xml.dist`) |
|---|---|---|---|---|---|
| `; Copyright (c) 2026 Acme` | ` * Copyright (c) 2026 Acme` inside `/* … */` | `// Copyright (c) 2026 Acme` | `# Copyright (c) 2026 Acme` | `-- Copyright (c) 2026 Acme` | `  Copyright (c) 2026 Acme` inside `<!-- … -->` |

- **The block ends at the first blank line.** A comment block a rule follows directly is that rule's documentation, not boilerplate.
- **Annotation lines** (`; @import`, `; @doc`) and module directives (`;# import`) are left out,
  and so are lines of only `;` (banners).
- **Text that would end the comment early** is broken up: `*/` becomes `* /` in C, and `--` becomes `- -` in XML.
- **With several inputs,** each input's block is included once.
- **JSON has no comments.** `package.json` and the interop `vectors.json` carry the header as an array in a `"//"` member, which npm and the harnesses ignore. `tsconfig.json` is read as JSON with comments, so it gets `//` lines.

**Formatters leave generated code as it is.** Running a project's formatter over the generated code changes nothing:

| Language | How |
|---|---|
| Go | The code is written as `gofmt` writes it. |
| Rust | The crate has a `rustfmt.toml` with `disable_all_formatting = true` (an inner `#![rustfmt::skip]` isn't stable Rust). A module from `cddlc::Build` is in `OUT_DIR`, which `cargo fmt` doesn't read. |
| Python | Each file has black's `# fmt: off` after its header comments, and ends with one newline. |
| TypeScript (Node.js, Zod) | The package has a `.prettierignore` listing its files. Prettier reads it only from the directory it runs in, so a repository that runs prettier from its root lists the generated package in its own `.prettierignore`. |

CI checks every reference schema against all four (`scripts/check-generated-format.sh`).

## Modules: `import` and `include`

cddlc reads the module structure directives of
[draft-ietf-cbor-cddl-modules](https://datatracker.ietf.org/doc/draft-ietf-cbor-cddl-modules/),
which basic CDDL reads as comments:

```cddl
start = COSE_Key
;# import rfc9052
```

Other forms: `;# import rfc9052 as cose`, `;# include label, values from rfc9052`,
`;# import empty_or_serialized_map from rfc9052 as cose`, `;# include rfc9237`. A directive is
a whole line, starting `;#`, with nothing after it.

- **`import`** brings in the rules the importing file refers to and doesn't define, and the
  rules those refer to, transitively. With a `from` clause, it starts from the rules named.
- **`include`** brings in every rule of the module, or exactly the rules named before `from`
  (`*` names them all).
- **`as ns`** names each rule brought in `ns.<rule>`, and its references too. A rule named
  without the prefix in an `import ... from` is also there by its own name.
- **Where modules are found:** a module is a file name, as `<name>` or `<name>.cddl`: beside the
  importing file, then in each `--include-dir`, then in each directory of `CDDL_INCLUDE_PATH`
  (separated as `PATH` is: by `:`, or `;` on Windows; default `.:`, `.;` on Windows). An empty entry there is cddlc's built-in collection: the CDDL
  of published RFCs, by name (`rfc9052`, `rfc9171`, `rfc9237`, ...), from the published-schema
  corpus. `CDDL_INCLUDE_PATH=.` leaves it out.
- A module's own directives are carried out first, so its rules include what it imports.
  `; @import "file.cddl"` still works as before, merging every rule of the file.
- A file may hold only directives and no rules of its own (RFC 9682 §3.1); it's an error when
  no rule is left once they're carried out.

`cddlc flatten` prints the result as basic CDDL, for tools that don't read directives (the
draft's `-2tcddl`). The directives also work from the command line, as the draft's §2.7 has
them (`-icose=rfc9052 -scose.COSE_Key`), with no file at all:

```bash
cddlc flatten schema.cddl                                   # its rules, directives carried out
cddlc flatten --import cose=rfc9052 --start cose.COSE_Key   # COSE_Key and what it uses
cddlc sample --import cose=rfc9052 --start cose.COSE_Key    # an example COSE_Key
cddlc generate msg.cddl --import rfc9052 -l rust -o out     # msg.cddl, with COSE as it needs
```

The flattened schema means the same: for every reference and published schema, its samples are
the original's (`crates/cddlc/tests/flatten_semantics.rs`), and the draft's own examples give
the rules the draft lists (`crates/cddlc/tests/module_cli.rs`).

## Pragma Reference

Pragmas are structured comments that influence code generation.  They appear on the line
immediately before the rule they annotate.

```cddl
; @capacity 32
; @doc "A list of recent sensor readings"
readings = [* sensor-reading]
```

| Pragma | Value | Description |
|---|---|---|
| `@import "path"` | Quoted path | Include another `.cddl` file (relative to the importing file, or `--include-dir`) |
| `@capacity N` | Integer | Maximum element count for `[* T]` / `[+ T]` arrays (overrides `--max-array`) |
| `@str-capacity N` | Integer | Maximum character count for unbounded `tstr` (overrides `--max-str`) |
| `@doc "text"` | String | Documentation comment attached to the generated type, or field (see above) |
| `@deprecated` | — | Emits a deprecation annotation on the generated type |
| `@default value` | Literal | Default value for a field |
| `@regex-hook name` | Identifier | Function to call for a `.regexp` check instead of the generated one |
| `@skip-validation` | — | Suppress constraint checks for a field |
| `@opaque` | — | Treat the type as raw bytes (pass-through, no decode) |

---

## Supported CDDL Constructs

| Feature | Syntax | Notes |
|---|---|---|
| Primitives | `bool`, `uint`, `int`, `float32`, `float64`, `tstr`, `bstr`, `any` | `float16` maps to `float32`/`double` |
| Named structs | `foo = { field: type, ? opt: type }` | Optional fields, integer map keys |
| Type choices (enums) | `status = "ok" / "warn" / "error"`, `shape = circle / square` | String, integer, mixed or map variants; a map value decodes to the variant whose members it has |
| Group choices | `event = { type: "start" // type: "stop", code: int }` | A choice between one map (or array) per alternative |
| Enumerations | `color = &colors`, `{ state: &( on: "on", off: "off" ) }` | The choice of a group's member values (`1 / 2 / 3`) |
| Arrays | `readings = [* float32]`, `[+ T]`, `[n*m T]` | Capacity from pragma or `--max-array` |
| Tables (open maps) | `props = { * tstr => any }`, `{ + uint => tstr }` | Any number of entries of the key and value types |
| Maps with other entries | `device = { id: uint, * tstr => tstr }`, `{ ? 1 => int, * label => any }` | Named members plus an `extra` member holding the other entries; their keys are text, integers, or a choice of them (`label = int / tstr`) |

| Type aliases | `device-id = tstr .size 16` | With optional constraints | ✓ |
| CBOR tags | `#6.1(uint)` | Tag verification on decode, emission on encode | ✓ |
| Tag number given as a type (RFC 9682) | `#6.<TAG>(scope)`, `#6.<1668546817..1668612095>(bstr)` | One number (`TAG = 1234`) is that tag. A type of several (a range, a choice, `uint`) is held as `any` by generated code; `cddlc validate` checks the tag number and the content, and `cddlc sample` makes one (warns) | ✓ |
| Simple value given as a type (RFC 9682) | `#7.<20..21>`, `#7.<25>`, `#7.<V>` | One number is `#7.n` (`#7.<25>` a float16); `20..21` is `bool`; others are `any` (warns) | ✓ |
| String escapes (RFC 9682) | `"\u{1F073}"`, `"\uD83C\uDC73"`, `"a\/b"`, `'Domino\'s'` | JSON's escapes, `\u{hex}`, surrogate pairs, `\'` in a byte string; an invalid escape or raw control character is an error. `b64'...'` takes base64 or base64url | ✓ |
| Generics | `pair<T> = [T, T]`, `pair<A, B> = [A, B]` | Monomorphised at use sites |
| Sockets | `$value /= uint`, `$$ext //= ( ? note: tstr )` | A type socket is the choice of its `/=` types; a group socket adds its members |
| Names | `session.status`, `$value`, `@owner` | `.` and `-` separate words, `$` and `@` are dropped: `SessionStatus`, `Value`, `Owner` |
| Imports | `; @import "common.cddl"` | Transitive, cycle-detected |
| Module directives (draft-ietf-cbor-cddl-modules) | `;# import rfc9052`, `;# include label, values from rfc9052`, `;# import rfc9052 as cose` | See [Modules](#modules-import-and-include) |
| Constraints | `.size`, `.range`, `.ge`, `.le`, `.gt`, `.lt`, `.eq`, `.ne`, `.regexp`, `.cbor`, `.cborseq` | |
| Type operators | `.within`, `.and`, `.bits`, `.plus`, `.cat`, `.det`, `.feature` | `.within` / `.and` add the other type's constraints; `.plus` / `.cat` / `.det` compute a literal from literals and rules that are one (`"full-date" .cat rfc3339`), map keys included (`(BASE .plus 1) => int` in a generic group, RFC 9165 Figure 1); `.feature` is the type it marks; `.bits` is checked by `cddlc validate` only. `.printf`, `.join` and other operators cddlc can't check warn |
| Embedded ABNF (RFC 9165) | `text .abnf ("date" .cat grammar)`, `bytes .abnfb ("oid" .det oid-abnf)` | `cddlc validate` checks the full grammar (RFC 5234 with RFC 7405's `%s` / `%i`, recursion included) over code points or bytes. Generated code checks it too, as the equivalent regular expression, when the grammar is text, ASCII and not recursive; otherwise it warns. `cddlc sample` makes values it accepts | ✓ |
| Text encodings (RFC 9741) | `tstr .b64u (bstr .size 32)`, `.b64c`, `.b64u-sloppy`, `.b64c-sloppy`, `.hex`, `.hexlc`, `.hexuc`, `.b32`, `.h32`, `.b45`, `.base10`, `.json` | Text holding bytes, an integer or JSON that must match the operand: checked by `cddlc validate`, not by generated code (each warns) |
| Embedded CBOR | `.cbor T`, `.cborseq T` | Inner `bstr` decoded as `T` |

A map has only the members its schema gives it (RFC 8610 §3.5): generated decoders reject a key
the schema doesn't define, as `cddlc validate` does. To accept other keys, say so in the schema
with `* tstr => any`.

---

### `any`

A member of type `any` holds any data item (#178). Most backends hold the item's encoding, which
encoding writes back unchanged; the others hold their CBOR or JSON library's value of it:

| Backend | CBOR | JSON |
|---|---|---|
| Rust | `AnyItem`, the item's bytes | `serde_json::Value` |
| C | `cbor_any_t`, a pointer and length into the input | `json_any_t`, the value's text |
| C++ | `std::string_view` of the item's encoding | `nlohmann::json` |
| C# | `byte[]` (`ReadEncodedValue` / `WriteEncodedValue`) | `JsonElement` |
| Go | `RawItem`, an alias of `cbor.RawMessage` | `RawItem`, an alias of `json.RawMessage` |
| Python | the value cbor2 decodes it to | the value `json` decodes it to |
| Java | the runtime's raw value (`Object`) | the runtime's raw value (`Object`) |
| Node | the value cborg decodes it to (`unknown`) | the value `JSON.parse` gives (`unknown`) |
| Lua | the runtime's item, written back byte for byte | the runtime's item |
| PHP | the runtime's `Item`, written back byte for byte | the runtime's `Item` |
| Swift | `CddlItem`, written back byte for byte | `CddlItem` |
| Dart | package:cbor's `CborValue` | the value `jsonDecode` gives (`dynamic`) |

A library's value comes back as the same value, though not always the same bytes: cbor2, Java and
Node rewrite a float's width, and Java and Node read map keys as text (each backend's README says
how). A choice's `any` alternative takes any item the others don't.

## Backend Capability Matrix

| Feature | Rust | C | C++ | C# | Node.js | Python | Dart | Go | Java | Lua | PHP | Swift |
|---|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| CBOR encode/decode | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| JSON encode/decode | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Structs | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Enums (string/int/mixed) | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Arrays / typed lists | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Record arrays (`[a: uint, b: tstr]`) | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Records with a repeated member (`[a: uint, * b: tstr, c: bstr]`) | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Repeated groups in arrays (`[* (a: uint, b: tstr)]`) | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Tables (`{ * tstr => V }`) | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Maps with other entries (`{ id: uint, * tstr => V }`) | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Type aliases | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| CBOR tags | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Optional fields | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Roundtrip tests | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Inline constraint validation | ✓ | ✓ | ✓ | ✓ | partial | partial | — | ✓ | ✓ | ✓ | ✓ | ✓ |
| dCBOR deterministic encoding | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| `#![no_std]` support | ✓ | N/A | N/A | N/A | N/A | N/A | N/A | N/A | N/A | N/A | N/A | N/A |
| Interop test harness | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | — | ✓ | ✓ | ✓ | ✓ | ✓ |

With `--dcbor`, every map is written with its entries in the order of their encoded keys
(RFC 8949 §4.2.1): a table's, and other entries among the named members (`{ id: uint, * tstr
=> V }`). Floats keep the width the CDDL gives them, as without `--dcbor`: a `float64` member
is always 8 bytes, since CDDL's `float64` (`#7.27`) takes no shorter float. In C and C++, the
entries are sorted in the buffer they're encoded to (`nanocbor_encoder_init`); a stream encoder
(`nanocbor_encoder_stream_init`) gets them unsorted. In Rust, a map struct sorts itself; a table
encoded on its own (a `BTreeMap`) and `--no-std` code need `dcbor_sort(&mut buf)` after encoding.

In CBOR, Rust, Python, Go, C, C++ and C# tables take integer or text keys. JSON objects
have text keys, and the TypeScript, Java and Lua value models read a map's keys as text, so
there tables need `tstr` keys. PHP holds a table with integer or text keys as a PHP array, and
one with any other key type (`int / tstr`, a struct) as a list of `[key, value]` pairs, since a
PHP array would turn the text key `"1"` into the integer `1`.

A map member with an integer key (`? 1 => int`, as in COSE headers and CWT claims) is written
with that integer key in CBOR, in every backend. In JSON, where object keys are text, the key is
its decimal text (`"1"`), and `cddlc validate` accepts it that way.

The member is named after the rule that names its label, as SenML, IODEF and CWT write them:
`? base-name => tstr` with `base-name = -2` is `base_name` (`baseName` in Java). A literal label
is named after its number: `? 1 => int` is `field_1`, `? -2 => tstr` is `field_minus2`. So is a
label whose rule's name another member of the map already has (`{ base_name: tstr, ? base-name => int }`).
Earlier releases named every integer label after its number (dgtlrift/cddlc#367).

A map with named members and other entries gets one more member, `extra` (or `extra_entries`
when a member is already called `extra`), holding the other entries: a map from text key to
value. Decoding puts every key that no named member has there; encoding writes them after the
named members. Their keys must differ from the named members' keys: the Python, TypeScript,
Go, Java, Lua, PHP, Swift and C# encoders (and C++ JSON) reject one that doesn't; the others write it
as is.

The other entries' keys can also be integers, or a choice of integers and text, as in COSE's
header maps (`header_map = { Generic_Headers, * label => values }`, `label = int / tstr`,
RFC 9052). An inline choice (`* (int / tstr) => any`, RFC 9203) becomes an enum of its own,
`<rule>-key`. These keys are CBOR only: JSON objects have text keys, so JSON output refuses
such a map with an error. In CBOR every language holds them (#181), and a named member's key
is told apart from an other entry's by type, so `1` and `"1"` can both be keys:
- **Rust, C, C++, C#, Python, Go, Java and Dart:** a map keyed by the key type (`Map<Label, Values>` in Java and Dart).
- **TypeScript:** a `ReadonlyMap` keyed by the key type. An enum key (`{ kind, value }`) is an object, which a `Map` compares by identity.
- **PHP and Lua:** a list of `[key, value]` pairs, as PHP arrays and Lua tables can't key by such a value.
- **Swift:** a list of `CddlPair(key, value)`, in order, as its tables are.

---

## Interoperability Testing

`--interop` generates canonical CBOR test vectors (using the Rust encoder as the reference
implementation) plus decode/roundtrip harnesses for each target language.  This lets you confirm
that a Rust encoder and a Python decoder agree on the wire format.

```bash
cddlc generate my_schema.cddl --interop --interop-langs rust,python -o generated/
```

Output layout:

```
generated/
  my_schema-cbor/          ← the generated library
  my_schema-interop/
    vectors.json           ← human-readable test vectors
    vectors.cbor           ← binary CBOR version of the vectors
    rust/interop_test.rs
    c/test_interop.c
    cpp/test_interop.cpp
    cpp/refapp.cpp           ← reference application (C++, C#, Python)
    csharp/InteropTests.cs
    csharp/refapp/           ← Program.cs, <schema>-cbor.RefApp.csproj
    nodejs/interop.test.ts
    python/test_interop.py
    python/refapp.py
    go/interop_test.go
    java/InteropTest.java
    lua/interop_spec.lua
```

See [`docs/interop-testing.md`](docs/interop-testing.md) for detailed instructions per language.

To test cddlc and the generated code against any schema, including one kept
outside this repository, `scripts/schema-fuzz.py --cddl PATH` puts random
values through each language's serializer and deserializer. It reports each
failure with its likely cause: the schema, the generated code or a runtime
library. `CDDLC_EXTERNAL_SCHEMAS` adds this to `scripts/test-all.sh` (see
[`docs/interop.md`](docs/interop.md#fuzzing-any-schema-including-one-kept-outside-the-repository)).

For C++, C#, Python, PHP, Swift, Go, Java and Node.js, the interop output also has a
reference application: a small CLI that decodes a value of any type, encodes it again
and reports the outcome as JSON. When decoding fails, the report gives the path, the
byte offset, the item found and what was expected (Java gives the decoder's message
for now). `scripts/refapp-matrix.py` builds the apps and checks each one's bytes with
the others; `scripts/decode-errors.py` checks that they agree on why bytes don't
decode. See
[`docs/interop.md`](docs/interop.md).

---

## Running the Build Validation Tests

The `backend-buildtest` crate invokes the real language toolchains to verify that generated code
actually compiles and its tests pass.  They are marked `#[ignore]`, so a plain `cargo test` skips
them; CI's `build-tests` job runs them for every language, with `CDDLC_REQUIRE_TOOLS=1` so that a
missing toolchain fails the job rather than skipping its schemas.

```bash
# All languages (requires all toolchains installed):
cargo test -p backend-buildtest --test build_validation -- --ignored --nocapture

# Single language:
cargo test -p backend-buildtest --test build_validation test_build_rust -- --ignored --nocapture
```

`scripts/interop.sh <lang>` runs the interop vectors for every reference schema through that
language's harness, as CI does after the build tests.

`scripts/test-all.sh` runs what a pull request's checks run on Linux, with the languages in
parallel (`-j N` at once, half the CPUs by default):

- formatting, spelling, line endings and the workspace tests;
- the library with only some backends, and the scripts' own tests;
- every crate packaged;
- the generated code's formatting;
- each language's build tests in every format, dCBOR included;
- the corpus build tests and interop;
- the CoAP reference applications, their load test and the S3 pipeline.

`scripts/tests/test_ci_parity.py`, which CI runs, fails when a workflow gains a step that
`test-all.sh` doesn't run. So a run that passes here passes the PR's Linux checks.

- **`--ci`:** a missing toolchain or tool fails its step, as in CI. Without `--ci` the step
  is skipped, and the summary lists it as skipped, not passed.
- **`scripts/ci-tools.sh`:** installs the tools CI installs for itself (typos, black,
  cbor2, pytest and prettier, at CI's versions) under `target/ci-tools`, without root.
  `test-all.sh` uses them from there. It also lists the toolchains still missing.
- **`--skip GROUP/STEP`:** leaves out a step this machine can't run, such as
  `java/coap-s3` without versitygw. The summary names it.
- **What it can't replace:** `platforms.yml`'s macOS and Windows jobs need those machines
  (`CDDLC_TEST_PLATFORMS`, below).

`scripts/test-all.sh -j 2 rust go` runs just those groups. `--no-interop` leaves out interop
and CoAP. `--list` prints each group's steps. Each run writes its own directory,
`target/test-all/<time>-<pid>/`: a log per step under each group's directory, and
`summary.txt`. Each group gets its own temporary directory, so nothing two groups write is
shared, and the Java group runs its Maven builds one at a time. It runs on Linux and macOS:
under macOS's own bash 3.2, with BSD tools, as well as GNU's (dgtlrift/cddlc#215).

#### Running the tests on other machines

By default `scripts/test-all.sh` runs everything on this machine (localhost). It uses other
machines only when `CDDLC_TEST_HOSTS` or `CDDLC_TEST_PLATFORMS` is set:

| Variable | Meaning | Default |
|---|---|---|
| `CDDLC_TEST_HOSTS` | Hosts to share the language groups with, as `user@hostname`, separated by spaces or commas: each group runs once, somewhere | unset: this machine only |
| `CDDLC_TEST_PLATFORMS` | Hosts that each run every selected group as well, the same form: the same steps on each platform, side by side (see below) | unset: none |
| `CDDLC_TEST_REMOTE_DIR` | Where each host keeps its checkout: `<dir>/<branch>/repo`, and each run's logs in `<dir>/<branch>/out/<run>` | `~/cddlc-dist-build` (on the host) |
| `CDDLC_TEST_REMOTE_ENV` | Variables for the host's run, e.g. `"CDDLC_PYTHON=/home/me/venv/bin/python"` | none |

```bash
CDDLC_TEST_HOSTS="me@build1 me@build2" scripts/test-all.sh
CDDLC_TEST_HOSTS="me@build1" CDDLC_TEST_REMOTE_DIR=/srv/cddlc scripts/test-all.sh rust java
```

**ssh must log in without a password.** The script runs ssh in batch mode, so it never prompts.
A host that would ask for a password or passphrase is skipped, and its groups run locally. To set
up a host once:

```bash
ssh-keygen -t ed25519            # if you don't have a key yet (~/.ssh/id_ed25519)
ssh-copy-id me@build1            # adds it to the host's ~/.ssh/authorized_keys
ssh-add ~/.ssh/id_ed25519        # only if the key has a passphrase: load it in ssh-agent
ssh -o BatchMode=yes me@build1 true && echo ok   # must print ok, with no prompt
```

To keep the same keys on every machine, [chezmoi](https://www.chezmoi.io) synchronizes dotfiles
through a git repository. It stores public keys as they are and private keys encrypted, with age
or gpg, so the repository never holds a private key in clear:

```bash
chezmoi init                                 # once, on the first machine
chezmoi add ~/.ssh/id_ed25519.pub ~/.ssh/config
chezmoi add --encrypt ~/.ssh/id_ed25519      # encrypted (set encryption = "age" or "gpg" in chezmoi.toml)
chezmoi cd && git push                       # to your (private) dotfiles repository
chezmoi init --apply <your-dotfiles-repo>    # on each build host
```

If a host's login check fails, `test-all.sh` says so and recommends the same.

**What runs where.**
- **Sharing:** the groups go to this machine and the hosts, longest first, each to whichever has
  the least work so far.
- **Checkout:** each host's checkout is cloned from `origin` once, then checked out at the
  branch's pushed commit (its upstream, or its merge base with `origin/main`).
- **Local changes:** every file that differs locally (committed, uncommitted or untracked) is
  copied over, and files deleted locally are deleted there.
- **Warm builds:** the host's `target/` is kept between runs.
- **Locking:** a lock keeps two runs out of one checkout.
- **Results:** each host runs its share with its own `scripts/test-all.sh`. Its progress lines
  show here, prefixed with its name, and its logs are copied back into this run's directory.
  `summary.txt` says where each step ran.
- **Fallback:** a host that can't be reached or synced has its groups run locally instead.

**A host needs:**
- git, with read access to `origin`. `git@github.com:…` needs the host's own GitHub SSH key, or
  agent forwarding.
- the toolchains of the groups it gets. On the host, `target/debug/cddlc-toolchains --check <lang>`
  checks one and prints its install command.

`CDDLC_REQUIRE_TOOLS`, `CDDLC_REQUIRE_REGISTRIES` and `CDDLC_NETWORK_RETRIES` are passed on to it.

**The same tests on every platform.** `CDDLC_TEST_HOSTS` spreads the work out. To test what
depends on the platform, `CDDLC_TEST_PLATFORMS` does the opposite: every selected group runs on
this machine and on each of those hosts.

```bash
CDDLC_TEST_PLATFORMS="me@winbox me@mac" scripts/test-all.sh
CDDLC_TEST_PLATFORMS="me@winbox" CDDLC_TEST_HOSTS="me@build1" scripts/test-all.sh c cpp rust
```

- **With `CDDLC_TEST_HOSTS`:** those hosts share this machine's part, and each platform host runs
  its full set. A host in both lists is a platform host only.
- **Sync:** a platform host is synced, locked and run as above, and its logs go to
  `<run>/platforms/<host>/`.
- **No fallback:** a platform host that can't be reached or synced, or doesn't finish a group,
  is reported in the summary and counts as a failure. Running its groups here would not test
  that platform.
- **Each platform is recorded:** every run, here and on each host, writes `platform.txt` to its
  run directory, with the OS and its version, the CPU architecture, and the versions of the
  toolchains (`rustc`, `cc`, `cmake`, `dotnet`, `go`, `node`, `java`, Python, `lua`, `php`,
  `swift`, `dart`).
- **Summary:** `summary.txt` adds a matrix of each step against each platform (`linux-x86_64`,
  `macos-arm64`, `windows-x86_64`, ...), and lists each failure with its log.
- **Same bytes:** with the `workspace` group, the summary also compares each platform's
  snapshot with this machine's (below). A file that differs counts as a failure.
- **Exit status:** nonzero if any step fails on any platform.
- **schema-fuzz** runs on this machine only, where the external schemas are.

**The same bytes on every platform** (dgtlrift/cddlc#217). `scripts/snapshot.sh DIR` generates
every reference schema in every language, format and option set that changes the output (C and
Rust runtimes, `--no-std`, `--dcbor`, Java EE, `--interop`). It writes the SHA-256 of every file to
`DIR/manifest.txt`, and keeps the files in `DIR/tree/` and packed in `DIR/tree.tar.gz`. `scripts/snapshot.sh --compare A B ...`
lists the files in which `B` and the others differ from `A`, with the first lines that differ.

- **Generated code:** path separators, line endings and hash-map iteration order would show here.
- **Encodings:** the interop vectors (`vectors.cbor` and `vectors.json`) are in the snapshot, and
  each language's interop harness re-encodes every vector byte for byte. When the vectors match
  across platforms and the harnesses pass on each, every language encodes alike everywhere:
  float formatting, integer widths, `char` signedness and dCBOR's key order included.
- **The header:** `CDDLC_REPRODUCIBLE` is set, so the header names no commit, branch or remote,
  and the schemas are given by their path from the repository's root.
- **A failure, or a schema a backend can't hold,** is kept as the variant's `status.txt` and
  `messages.txt`, so one that fails on a single platform shows up too.
- **In test-all.sh,** the `workspace` group's `snapshot` step keeps the list and the files
  (packed, about 10 MB) in `<run>/workspace/snapshot/`.
- **In CI,** the `snapshot` jobs run on Linux, macOS and Windows, and `same bytes on every OS`
  compares them.

A Windows host runs under Git for Windows's bash, reached through the OpenSSH server with bash as
its default shell. WSL runs Linux toolchains, so it doesn't test Windows.

To see which languages this machine can test, and how to install the rest, run
`target/debug/cddlc-toolchains` (built by `cargo build`). A language whose toolchain is missing
is skipped, and its install command is printed once. The command is for this host's package
manager: apt, dnf, zypper, pacman, apk, Homebrew or Chocolatey. Set `CDDLC_PKG_MANAGER` to pick
another. With `CDDLC_REQUIRE_TOOLS=1`, as in CI, a missing toolchain fails instead.

A build that can't reach a package registry (a rate limit such as Maven Central's 429, a
timeout, DNS) is retried `CDDLC_NETWORK_RETRIES` times (default 2). If it still can't, it's
reported as *unavailable*, and in CI as a GitHub Actions warning, not as a failure. A registry
outage therefore doesn't fail a required check on an ordinary pull request. A release PR
(release-plz's `release-plz-*` branch, or the `release` label) is different: CI sets
`CDDLC_REQUIRE_REGISTRIES`, and an unavailable schema fails it, so a release can't go out
with a language that wasn't tested. CI also caches each language's downloads between runs.

### Published schemas

`crates/cddlc/tests/corpus/` holds CDDL written by others: the RFC collection that
[cabo/cddlc](https://github.com/cabo/cddlc) bundles (COSE, CWT, CoSWID, EDHOC, ...) and
WebDriver BiDi. `cargo test -p cddlc --test corpus` generates each one in every language
and format. A schema cddlc can't take yet is listed with its error and the issue tracking it,
and the test fails when one starts working, so the list stays current.

`crates/backend-buildtest/tests/corpus_build.rs` then builds what generates, with each
language's toolchain, and runs its generated tests, as the build tests do for the reference
schemas (one ignored test per language, `corpus_rust` to `corpus_swift` and `corpus_zod`;
CI runs each in its language's build-tests job). Its cases come from the same list
(`crates/cddlc/tests/corpus/cases.rs`). A schema whose generated code doesn't build or pass
its tests yet is listed with the issue tracking it (#437–#456), and a listed one that
starts passing fails the test.

---

## Known Gaps and Future Enhancements

### Missing backends

| Language | Priority | Notes |
|---|---|---|
| Kotlin | High | Very common for Android; Kotlin can use the Java backend's output today |
| Zig | Low | Attractive for embedded / no-std targets |

### Per-backend gaps

- **Dart**: a `uint` above 2^63 − 1 is held as its
  64-bit pattern, a negative `int` (`BigInt.from(n).toUnsigned(64)` gives its value), and written
  back unsigned, as Java holds one in a `long`.
- **Go**: `float16` is written at float32 width.
- **Java**: `float16` is written at float32 width; Jakarta EE `@Size` on text counts UTF-16 chars, not UTF-8 bytes.
- **Lua**: `float16` is written at float32 width; Lua 5.3+ only (no LuaJIT).
- **PHP**: `.cbor`, `.cborseq` and the text encodings (`.b64u`, `.json`, ...) aren't
  checked; 64-bit PHP only. A `uint` above `PHP_INT_MAX`
  is held as its 64-bit pattern, a negative `int` (`sprintf('%u', $n)` prints it).
- **Swift**: `.cbor`, `.cborseq` and the text encodings (`.b64u`, `.json`, ...) aren't
  checked. The reference application has no `fill` yet.
- **Rust**: `ciborium` and `cbor4ii` runtime options are listed in the CLI but the backend only fully implements `minicbor`.
  A recursive type (`tree = { ? left: tree }`) holds a `Box` where it would contain itself, so with `--no-std`
  such a schema needs `alloc`. The runtime's own types live in modules of their own,
  `cddlc_runtime` (`ErrorCode`, `FieldError`) and `cddlc_bits` (`BitsCheck`). They're
  re-exported at the crate root unless a rule takes the name, as WebDriver BiDi's
  `ErrorCode` does.
- **C**: a member or alternative that holds its own type again (`tree = { ? left: tree }`,
  `binop = [op, lhs: expr, rhs: expr]` with `expr = int / binop`) is a pointer. Decoding gets its
  memory from the caller's `alloc` callback, and fails with `ERR_ALLOC` without one.
  `<module>_<type>_release()` gives it back through the `release` callback. In JSON, decoding uses
  `calloc`, and `_release` uses `free`. A repeated member, or a map's other entries, that holds its
  own type again isn't supported yet (#156).
- **C++**: a member or alternative that holds its own type again is a `Box<T>`: a value type
  with deep copy and `==`, whose value lives elsewhere, empty when an optional member is absent.
  With `--alloc heap`, it's on the heap. Otherwise decoding takes its memory from
  `Callbacks::alloc` and gives it back through `Callbacks::release`, and fails with
  `ErrorCode::AllocFailed` without them. A copy is made on the heap. JSON boxes use the heap.
  A repeated member, or a map's other entries, that holds its own type again isn't supported
  yet (#156).
- **Go**: a required member or variant that holds its own type again, by value, is a pointer
  (`Lhs *Expr`); an optional member is one already, and a slice or map ends the cycle. `Validate`
  rejects a nil required pointer, and `NewExprBinop(x)` takes the value.

### Schema language gaps

- **Groups** are inlined where they are used: group references, `? group`, unwrapped maps
  and arrays (`~base`) and group sockets (`$$ext //= (...)`). A choice between groups
  (`{ a: uint // b: tstr }`, or a group `g = (a // b)` used in one) is a choice between maps
  or arrays, one per alternative, up to 256 of them. Alternatives that differ by a text literal
  under one key (`method: "browser.close"` / `method: "session.end"`) are named after it
  (`<rule>-browser.close`); others are numbered (`<rule>-alt1`, ...). A socket extended by
  more than one `//=` with choices is rejected as unsupported; several `//=` extensions of one
  socket add members rather than alternatives.
- **A repeated group in a map** (`{ * g }`, `{ + (k: v) }`, `{ * $$ext }`; #135) is its
  members, each repeated as the group is. A map holds a key once, so a member with a fixed
  key is optional when the group may be absent, required when it must appear, and an error
  when it must appear twice or more; a member with a computed key holds as many entries as
  the repeats give (`* (label => tstr)` is `* label => tstr`, and `2*3 (1*2 tstr => uint)`
  is `2*6 tstr => uint`). A group choice or socket repeated any number of times
  (`* $$ext`) is all of its alternatives' members, each so repeated, and one nothing
  extends is no members. A group choice that must appear (`+ (a // b)`) is rejected as
  unsupported.
- **A repeated group in an array** (`[* (a: uint, b: tstr)]`, or `[+ pair]` for a group rule
  `pair`) is a list of `<rule>-entry` records whose members sit inline: `[1, "x", 2, "y"]` holds
  two. Each repetition must have the same members, so a group with optional or repeated
  members, or with choices, is rejected as unsupported, as is a repeated group among other
  array members (`[id: uint, * (a: uint, b: tstr)]`).
- **An optional member of a record** can come anywhere, as in COSE's `Sig_structure`
  (`[context, body_protected, ? sign_protected, external_aad, payload]`). With one
  optional member, the array's length says whether it's there. A record with more than
  one is matched by type (below), as the length alone doesn't say which are present
  (#521).
- **A repeated member of a record** (`[primary, * extension, payload]`, RFC 9171's `bundle`)
  holds its items inline, where it stands, as a list. When every other member is required,
  the array's length says how many items it has; its bounds (`+`, `n*m`) are checked when
  encoding and decoding.
- **Records matched by type** (#134, #521): a record with a repeated member beside an
  optional one or another repeated one (`[type, ? initiator, * option]`, RFC 8990), or
  with more than one optional member, can't be read by length alone. Its items are matched to members as CDDL matches a group: in order,
  each member taking as many items as fit it (an item fits when it decodes as the
  member's type and meets its controls), backing off when the members after it can't
  match the rest. `[? a: tstr, b: tstr, * c: uint]` reads `["x", 1]` as no `a`, `b` "x"
  and `c` [1]. Encoding writes every present item in order, with no constraint on which
  optional members are set. `cddlc validate` matches the same way. The JSON Schema and zod
  output check only such a record's length.
- **A map member that may repeat** (`{ * tag: tstr }`): a map holds a key once (RFC 8610 §3.5),
  so it's optional, and one that must appear (`+ tag`, `1*3 tag`) is required, each with a
  warning. One that must appear twice or more (`2*3 tag`) is rejected (#184). A record's
  repeated member is a list (see above).
- **Maps with named members and other entries** need text or integer keys (or a choice of
  them) for the other entries; other key types there (`{ a: uint, * bstr => any }`) are
  rejected with an "unsupported" error (#136).
  A key that is a rule or computation giving one literal (`iodef-version => text` with
  `iodef-version = 1`, `(X .plus 1) => int`) is that literal, not a computed key.
  Integer keys there are CBOR only (#136, #181).
- **Several members with computed keys** (RFC 9581's
  `{ uint => any, * (nint/text) => any, * uint => any }`): an entry no named member takes
  goes to the first of them, in schema order, whose key type it matches, whose key's
  `.regexp` and `.size` it meets (`* (tstr .regexp "x-[a-z]+") => tstr`), and that still
  has room for it; each must then have its fewest entries. `cddlc validate`,
  `cddlc sample`, JSON Schema and zod handle them, and so do the Rust, Python, Go, Java,
  Node.js, C, C++, Swift, Lua, Dart, PHP and C# backends, in CBOR and JSON. In JSON every
  key is text, so the members' keys must all be text there: a choice of text literals as
  a key (`* ("a" / "b") => any`) beside another computed member is refused, naming #136.
  C++ and C# read a JSON object's entries in their own order (C++ by key), and keep no
  wire order there.
  In Rust and Python, such a map's `others()` walks its other entries in the order they
  were decoded, each with the member it went to: in Rust as
  `EtimeFrameworkOther::Extra3(&5, &v)`, in Python as `(member, key, value)`. The order is
  kept in `other_order`, which takes no part in comparisons.
  In Go, `Others()` returns them as `{Member, Key, Value}`, kept in `OtherOrder`; since
  `reflect.DeepEqual` sees every field, clear `OtherOrder` to compare a decoded value with
  one built in code.
  In Java, `others()` returns them as `Other(member, key, value)` records, kept in the
  `otherOrder` component, which `equals` and `hashCode` leave out; a constructor without
  it builds a value with no recorded order.
  In Node.js, `<type>Others(val)` returns them as `{ member, key, value }`; the order is
  kept in `other_order`, a property that isn't enumerable, so comparisons leave it out
  (and a spread copy doesn't carry it).
  In C, the struct's `other_order` array holds, in wire order, each other entry's member
  (`<type>_other_t`, e.g. `ETIME_FRAMEWORK_OTHER_EXTRA_3`) and its index there; decoding
  sets it, and code that changes the entries keeps it in step or clears it.
  C++ is the same, with a nested `Other` enum class and an `other_order` that `==` leaves
  out.
  In Swift, `others` returns them as a nested `Other` enum (`.extra3(key, value)`); the
  order is kept in `otherOrder`, a `CddlWireOrder` that takes no part in `==` or hashing.
  In Lua, `M.<Type>.others(v)` returns them as `{ member, key, value }`; the order
  (`M.<Type>.other_order(v)`) is kept beside the value in a weak table, not in it, so
  comparisons leave it out (and a copy doesn't carry it).
  In Dart, the `others` getter returns them as `<Type>Other(member, key, value)`, with a
  `<Type>OtherMember` enum; the order is kept in `otherOrder`, `(member, key)` records,
  empty for a value built in code.
  In PHP, `$v->others()` returns them as `['member' => ..., 'key' => ..., 'value' => ...]`;
  the order (`$v->otherOrder()`) is kept beside the value in a `WeakMap`, not in it, so
  `==` and `assertEquals` leave it out (and a clone doesn't carry it).
  C# is like Java: `Others()` returns nested `Other(Member, Key, Value)` records, and the
  order is kept in `OtherOrder`, `(Member, Key)` pairs, empty for a value built in code.
### Validator gaps (`cddlc validate`)

- **Tagged prelude types** (`tdate`, `time`, `uri`, `b64url`, `biguint`, `bigint`,
  `encoded-cbor`, `regexp`, `mime-message`, `cbor-any`, ...) validate permissively
  (any value passes) rather than against their RFC 8949 §6.1 JSON mapping — `cddlc-ir`
  collapses these prelude names to `Primitive::Any` during lowering, before the name
  reaches the validator. Explicit tags written directly in a schema (`#6.0(tstr)`) are
  unaffected. See `crates/cddlc-validate/src/lib.rs` for detail.
- **CSV** fields are text, or with `--csv-numbers` JSON numbers: there's no per-column
  translation (to `bstr`, a tag, a date), which draft-bormann-cbor-cddl-csv leaves to the
  application.
- **EDN** application extensions other than `h`, `b64`, `b32` and `h32` (`dt'...'`, `ip'...'`)
  are refused, not translated.

### Tooling gaps

- No **watch mode** — regeneration requires re-running the CLI manually.
- No **schema diff / migration** tooling to detect breaking changes between schema versions.
- No **JSON Schema** or **Protobuf** import — `cddlc` is CDDL-only.
- The `--dry-run` flag reports type counts but does not emit a machine-readable IR dump.
- The interop test harness does not include Dart.
- Not published on crates.io (#111); releases attach a static x86-64 Linux binary, or build from source.

---

## Project Layout

```
cddlc/
├── Cargo.toml                 Workspace manifest; the root `cddlc` package (the release)
├── CHANGELOG.md               Written by release-plz
├── release-plz.toml           Release settings
├── scripts/release.sh         Release PRs, and the release steps by hand
├── crates/
│   ├── cddlc-parser/          RFC 8610 parser
│   ├── cddlc-ir/              IR lowering
│   ├── cddlc-codegen/         Backend trait + utilities
│   ├── cddlc/                 the cddlc command and library
│   ├── backend-rust/
│   ├── backend-c/
│   ├── backend-cpp/
│   ├── backend-csharp/
│   ├── backend-nodejs/
│   ├── backend-python/
│   ├── backend-dart/
│   ├── backend-go/
│   ├── backend-java/
│   ├── backend-lua/
│   ├── backend-php/
│   ├── backend-swift/
│   ├── backend-schema/        JSON Schema and Zod
│   ├── backend-interop/       Cross-language interop vectors
│   └── backend-buildtest/     Build validation harness
├── examples/
│   ├── coap/                  CoAP reference applications, per language, and their runner
│   └── swift-ios/             SwiftUI app using a generated Swift package (iOS)
├── docs/
│   ├── interop-testing.md     Interop vectors and harnesses, per language
│   ├── interop.md             Reference applications, decode errors, the matrix
│   └── interop-report.schema.json
└── test_all                   Shell script: run all backend smoke tests
```

## Code Style

cddlc's sources are formatted by rustfmt: run `cargo fmt --all` before
committing. CI and `scripts/test-all.sh` run `cargo fmt --all --check`, which
fails, printing the changes it would make, when a file isn't formatted.

Spelling is checked with [typos](https://github.com/crate-ci/typos) (`cargo install typos-cli`,
then `typos` at the top of the repository). CI checks the tree, and the generated code in
`scripts/check-generated-format.sh`, which catches a misspelling in an emitter once. `scripts/test-all.sh` runs it
when it's installed. A word it flags that is right (COSE, a variable name) goes in
`_typos.toml`'s `[default.extend-words]`; the published RFCs' CDDL in
`crates/cddlc/tests/corpus/` isn't checked.

Lists that many changes add to (the `pub use` lists in `cddlc-codegen`, the
reserved-name lists) hold one item per line, sorted, with a trailing comma, and
carry `#[rustfmt::skip]` so `cargo fmt` keeps them that way. Branches that each
add an item then touch different lines, and git merges them without a conflict
unless the two items sort next to each other.

## Releasing

Releases are made with [release-plz](https://release-plz.dev): a release PR bumps the workspace version and writes `CHANGELOG.md` from the conventional commit messages (`feat(scope): …`, `fix(scope): …`), and merging it tags `v<version>` and makes the GitHub release, with a static x86-64 Linux binary attached, and publishes every crate but `backend-buildtest` to crates.io. Release PRs are opened with `scripts/release.sh pr` (with release-plz, rustup and gh installed). When one is merged, `.github/workflows/release-plz.yml` makes the release, attaches the binary and, when the repository has a `CARGO_REGISTRY_TOKEN` secret, publishes the crates; `release`, `binary` and `publish` do the same by hand. The workflow never opens pull requests, as that needs the repository setting that lets Actions create and approve them, which stays off.

```bash
export GIT_TOKEN="$(gh auth token)"
scripts/release.sh pr        # the release PR; review and merge it
# The workflow then releases. Without GitHub Actions, by hand:
scripts/release.sh release   # the tag and the GitHub release
scripts/release.sh binary    # at the tag: the binary and its .sha256, attached
CARGO_REGISTRY_TOKEN=… scripts/release.sh publish   # at the tag: every crate to crates.io
```

`cargo package --workspace --exclude backend-buildtest` checks the crates can be published:
each is built from its own `.crate`, against the others'.

`publish` publishes one crate at a time, each after the crates it depends on. A crate already on crates.io at that version is skipped, so a run that stopped can be run again. When crates.io's limit on new crates is hit (a few at once, then about one every ten minutes), it waits ten minutes and tries again. Publishing every crate for the first time can therefore take a couple of hours.

---

## License

Licensed under MIT OR Apache-2.0 at your option.
