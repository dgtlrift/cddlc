# backend-csharp

Generates a complete C# / .NET 8 library — a library project, an xUnit test project and a solution of the two
project — from an `IrModule`.  The generated code uses `System.Formats.Cbor` (inbox in
.NET 6+) for CBOR and `System.Text.Json` for JSON.

## Position in the pipeline

```mermaid
flowchart LR
    A["cddlc-ir\nIrModule"] --> B["cddlc-codegen\nBackend trait"]
    B --> C["backend-csharp\n(this crate)"]:::active
    C --> D["📁 Schema.csproj\n📁 Schema.cs\n📁 Tests/SchemaTests.cs"]
    classDef active fill:#d4edda,stroke:#28a745
```

## Generated output layout

```
<output>/<module>-cbor/
  <module>-cbor.sln                  # the library and its tests
  src/
    <module>-cbor.csproj             # the library: net8.0, packable as a NuGet package
    <Module>.cs                      # all types with encode/decode methods
  tests/
    <module>-cbor.Tests.csproj       # xUnit, referencing the library
    RoundtripTests.cs                # roundtrip test for every type
```

## What is generated per IR type

### Structs

```csharp
public sealed class Device
{
    public string  Id     { get; set; } = string.Empty;
    public bool    Active { get; set; }
    public string? Label  { get; set; }    // optional: null when absent

    public static Device Default => new();

    public void Encode(CborWriter writer)          { … }   // --format cbor
    public static Device Decode(CborReader reader) { … }

    public byte[] ToJson()                         { … }   // --format json
    public static Device FromJson(byte[] data)     { … }
}
```

- Optional members are nullable (`string?`, `long?`). An absent one is left out of the
  map rather than written as `null`.
- An optional nil member (`? gone: nil`) is a `DBNull?`: `null` when absent,
  `DBNull.Value` when it's there (its value is always null).
- A record (`[x: int, y: int]`) is a class too, encoded as an array of its members' values
  in order; in JSON a generated `JsonConverter` writes it as an array.
- A member whose type is an inline choice of different C# types (`int / float`) is an
  `object` holding one of them. Encoding writes the alternative the value holds; decoding
  tries the alternatives in order.
- Floats are written at their CDDL width (`float32` as four bytes); with `--dcbor`, in the
  shortest form that keeps the value.

### Enums

```csharp
public abstract class Status
{
    public sealed class Ok : Status { public static readonly Ok Instance = new(); … }
    …
    public static Status Decode(CborReader reader) { … }
}
```

A variant that is a literal (`"ok"`, `1`, `nil`) is a singleton that writes its literal;
any other variant holds a value of its type. Decoding returns the first variant, in the
CDDL's order, that the item matches.

### Arrays

```csharp
public List<float> Items { get; set; } = new();
// encoded as a definite-length CBOR array
```

### Aliases

```csharp
// Transparent alias — generated as a using directive or documented typedef
```

## `any`

A member of type `any` is any data item (dgtlrift/cddlc#178): in CBOR, a
`byte[]` holding the whole item's encoding (`CborReader.ReadEncodedValue`),
which encoding writes back unchanged (`CborWriter.WriteEncodedValue`) and a
`CborReader` over it decodes further; in JSON, a `JsonElement`. A choice's
`any` alternative takes any item the others don't.

A rule named like a member every generated class has (`Items`, `Entries`,
`Value`, `Default`, `Encode`, `Decode`, `ToJson`, `FromJson`) is renamed
`<module>-<rule>`, as a class can't have a member of its own name.

## Decode errors

Each type has `FromCbor(byte[])`, which decodes all of the bytes. On failure it
throws a `CborDecodeException` (a `CborContentException`) that says where and why
(dgtlrift/cddlc#164):

```csharp
try { var plan = Plan.FromCbor(data); }
catch (CborDecodeException e)
{
    // e.Path        "$.steps[1].id": from the root; [1] is an index or an integer key
    // e.Offset      28: the item's byte offset
    // e.Found       "\"x\"": the item, in diagnostic notation
    // e.Expected    "uint": the type as CDDL writes it, or what was missing
    // e.Constraint  true when the item broke a control (.le, .size, ...)
    // e.Attempts    for a choice: why each alternative didn't decode
}
```

`Decode(CborReader)` is still there, for a reader you manage yourself; it throws
the reader's own exceptions.

## Supported serialization formats

| `--format` | Generated code |
|---|---|
| `cbor` | `System.Formats.Cbor.CborWriter` / `CborReader` |
| `json` | `System.Text.Json.JsonSerializer` |

## dCBOR support

When `--dcbor` is passed, CBOR map writes sort keys before encoding, producing
deterministic output compatible with COSE and similar protocols.

## Build and test

```bash
cd <output>/<module>-cbor/
dotnet test                     # builds both projects and runs the tests
dotnet pack -c Release -o out   # out/<module>-cbor.0.1.0.nupkg: the library alone
```

The package is named after the module (`<module>-cbor`, or `-json`), at version
0.1.0; set `<PackageId>`, `<Version>` and the rest in `src/<module>-cbor.csproj`
to publish it.

Requires .NET 8 SDK or later.

## Known gaps and future enhancements

- **`.regexp`** is checked with .NET's `Regex`, matching the whole text, unless a
  `@regex-hook` names a function to call instead. .NET's grammar is close to the
  XSD one CDDL names, but not the same.
- **`System.Formats.Cbor` requirement**: requires .NET 6+; no fallback for .NET Framework
  or older .NET Core targets.
- **Mutable properties**: all properties use `{ get; set; }`; a `--immutable` option for
  `init`-only / `required` members would be more idiomatic for C# 11+.
- **No source generators**: encode/decode is explicit method bodies; a Roslyn source
  generator approach would allow incremental SDK-integrated regeneration.

## License

MIT OR Apache-2.0
