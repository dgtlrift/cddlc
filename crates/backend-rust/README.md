# backend-rust

Generates a complete Rust crate — `Cargo.toml`, `src/lib.rs`, and `tests/roundtrip.rs` —
from an `IrModule`.  The generated crate uses [minicbor](https://docs.rs/minicbor) (default)
for CBOR encoding and decoding, with optional `#![no_std]` support for embedded targets.

## Position in the pipeline

```mermaid
flowchart LR
    A["cddlc-ir\nIrModule"] --> B["cddlc-codegen\nBackend trait"]
    B --> C["backend-rust\n(this crate)"]:::active
    C --> D["📁 Cargo.toml\n📁 src/lib.rs\n📁 tests/roundtrip.rs"]
    classDef active fill:#d4edda,stroke:#28a745
```

## Generated output layout

```
<output>/
  Cargo.toml          # crate manifest with minicbor dep
  src/
    lib.rs            # all generated types with encode/decode impls
  tests/
    roundtrip.rs      # #[test] for every type: encode → decode → assert_eq!
```

## Runtime options (`--runtime`)

| Runtime | Notes |
|---|---|
| `minicbor` (default) | Zero-copy, `#[no_std]`-compatible, derive-based; best for embedded |
| `ciborium` | Serde-based; integrates with the broader serde ecosystem |
| `cbor4ii` | Alternative serde + CBOR backend |

## Feature flags

| Option | Generated code change |
|---|---|
| `--no-std` | Builds as `#![no_std]` under the crate's `no-std` feature, with no allocator. `tstr` is `heapless::String<N>` and `bstr` is `heapless::Vec<u8, N>`, with `N` from `--max-str`; arrays are `heapless::Vec<T, N>` and tables `heapless::LinearMap<K, V, N>`, with `N` from `@capacity` or `--max-array`, and get their own `encode_<name>` / `decode_<name>` functions, since minicbor has no heapless support. Decoding fails on a value longer than its capacity. |
| `--dcbor` | Struct encode sorts map keys before writing (deterministic CBOR per RFC 8949 §4.2) |
| `--alloc stack` | Arrays backed by `heapless::Vec<T, N>` |
| `--alloc heap` | Arrays use `std::vec::Vec<T>` |
| `--namespace NS` | Wraps all types in `pub mod NS { … }` |

## What is generated per IR type

### Structs (`StructDef`)

```rust
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id:     String,
    pub active: bool,
    pub label:  Option<String>,   // optional field
}

impl minicbor::Encode<()> for Device { … }
impl<'b> minicbor::Decode<'b, ()> for Device { … }
```

- CBOR encode: writes a definite-length map with string or integer keys.
- CBOR decode: reads map entries by key; handles optional fields.
- JSON encode/decode (when `--format json`): `serde::Serialize` + `Deserialize` derives.
- Field names that are Rust keywords become raw identifiers (`type` → `r#type`; `self`, `Self`,
  `super`, `crate` → trailing `_`); the wire name is unchanged.
- Single-literal fields (`cat: "kernel"`): in JSON mode they get a zero-sized marker type that
  serializes as the literal and rejects other values, so untagged unions of structs decode to
  the right variant. In CBOR mode the field stays `String`/integer, `Default` fills in the
  literal, and decode validates it. CBOR unions of named types decode by trying each variant.

### Enums (`EnumDef`)

```rust
pub enum Status { Ok, Warn, Error }
```

- String variants encode to/decode from a CBOR text string.
- Integer variants encode to/decode from a CBOR integer.
- Mixed variants use a tagged union encoding.

### Arrays (`ArrayDef`)

```rust
pub type Readings = Vec<f32>;              // --alloc heap
pub type Readings = heapless::Vec<f32, 16>; // --alloc stack / --no-std
```

### Aliases (`AliasDef`)

```rust
pub type DeviceId = String;               // with .size constraint → assertion in helpers
```

### `any`

A member of type `any` is any data item. In CBOR it's the generated
`AnyItem`, which holds the item's encoding (`heapless::Vec` with `--no-std`):
decoding keeps the item's bytes, encoding writes them back unchanged, and
`as_bytes()` gives them to decode further. Its default is `null`. A choice's
`any` alternative takes any item the others don't. In JSON, `any` is a
`serde_json::Value` (dgtlrift/cddlc#178).

## Allocation strategies

```mermaid
flowchart LR
    S["--alloc"] --> H["heap\nstd::vec::Vec\nstd::string::String"]
    S --> A["arena (default)\nbump-alloc-friendly"]
    S --> K["stack\nheapless::Vec<T,N>\nheapless::String<N>"]
```

## dCBOR support

When `--dcbor` is passed, struct encode implementations sort map entries by key before
writing.  This produces canonical CBOR output required for COSE signing.

## Constraint validation

| Constraint | Generated code |
|---|---|
| `.size N` | `assert!(s.len() == N)` |
| `.size (min..max)` | `assert!(s.len() >= min && s.len() <= max)` |
| `.range (a..b)` | `assert!(v >= a && v <= b)` |
| `.ge/.le N` | `assert!(v >= N)` etc. |
| `.regexp "pat"` | Matches the whole text on a table built from the pattern (no dependency, `no_std` too), or calls a `@regex-hook` function |

## Decode errors

With the `alloc` feature (on by default), `cddlc_runtime::errors::decode::<T>(bytes)`
decodes all of `bytes` and, on failure, says where and why (dgtlrift/cddlc#164):

| `DecodeFailure` | |
|---|---|
| `path` | from the root: `$.readings[1].value`, `$["a b"]`, `$[1]` for an integer key |
| `offset` | the byte offset of the item at `path`, its tags included |
| `found` | that item in diagnostic notation: `"x"`, `h'0102'`, `array(2)`, `1("x")` |
| `expected` | what was expected there |
| `constraint` | `true` when the item had the right type but broke a control (`.le 9`) |

minicbor's error has the position of the item that failed, and the generated code
gives its own errors (a missing or unknown member, a wrong tag, a broken control) one
too; `cddlc_runtime::errors::explain(bytes, &err)` walks the input to it for the rest.
`minicbor::decode` still works as before. The reference application
(`<schema>-interop/rust/refapp.rs`, built as the crate's `src/bin/refapp.rs`) reports
every field, and agrees with the other languages' (`scripts/decode-errors.py`).

## Known gaps and future enhancements

- **`ciborium` and `cbor4ii` runtimes**: only `minicbor` is fully implemented; others are
  accepted by the CLI but fall through to `minicbor` codegen.
- **Constraints as `TryFrom`**: constraints are currently emitted as `assert!` panics; a
  `TryFrom<RawType>` pattern returning `Result` would be more idiomatic.
- **No `Default` derive**: optional fields default to `None` but no `Default` impl is
  generated, which is useful for builder patterns.
- **`heapless` version pinning**: the generated `Cargo.toml` pins a specific `heapless`
  version; workspace conflicts can arise if the user already depends on a different version.
- **`@doc` as Rust `///` comments**: doc pragmas reach the IR but are not rendered as
  `///` doc-comment lines in the generated source.

## License

MIT OR Apache-2.0
