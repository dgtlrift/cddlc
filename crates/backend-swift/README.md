# backend-swift

Generates a SwiftPM package from an `IrModule`. Each CDDL type becomes a Swift
type, and the package carries its own CBOR or JSON codec and XCTest roundtrip
tests. It needs Swift 5.9 or later and has **no dependencies**, not even
Foundation. It builds wherever Swift's standard library does: macOS, iOS and
the other Apple platforms, Linux and Windows.

## Position in the pipeline

```mermaid
flowchart LR
    A["cddlc-ir\nIrModule"] --> B["cddlc-codegen\nBackend trait"]
    B --> C["backend-swift\n(this crate)"]:::active
    C --> D["📁 Package.swift\n📁 Sources/*.swift\n📁 Tests/RoundtripTests.swift"]
    classDef active fill:#d4edda,stroke:#28a745
```

## Generated output layout

```
<output>/<module>-cbor/
  Package.swift                         # swift-tools-version:5.9; a library and its tests
  Sources/<Module>/<Type>.swift         # one type per CDDL type
  Sources/<Module>/CddlRuntime.swift    # the item model, the checks, and the CBOR (or JSON) codec
  Sources/<Module>/CddlRegexps.swift    # each .regexp's table, when the schema has one
  Tests/<Module>Tests/RoundtripTests.swift
```

The module is the module name in PascalCase (`iot-sensor` → `IotSensor`), or
`--namespace` (`acme.iot` → `AcmeIot`).

```bash
cddlc generate schema.cddl -l swift -o generated/
cd generated/<module>-cbor
swift test
```

To use the package from an app, add it as a local package dependency (Xcode:
File › Add Package Dependencies › Add Local), or copy `Sources/<Module>` into
the app's target.

## Usage

```swift
import IotSensor

let reading = SensorReading(sensorType: .temperature, value: 21.5)
let bytes = try SensorReading.encode(reading)   // throws CddlError if it breaks a constraint
let back = try SensorReading.decode(bytes)      // throws CddlError on invalid input
```

Every type `T` has static `T.validate(_:)`, `T.encode(_:)` and `T.decode(_:)`.
It also has `T.toItem(_:)` and `T.fromItem(_:)`, to and from `CddlItem`. An
alias is a `typealias`, so its functions are on `TCodec`. Encoded data is
`[UInt8]`, which converts to and from `Data` with `Data(bytes)` and
`[UInt8](data)`.

| CDDL | Swift |
|---|---|
| map or record (struct) | a `struct` with a `var` per member and an initializer taking them in order; optional members are `nil` when absent |
| choice of text literals only | an `enum T: String` (`SensorType.temperature`) |
| choice of integer literals only | an `enum T: Int64` |
| any other choice | an `indirect enum` with a case per variant, holding its value if it has one (`Shape.circle(c)`) |
| array | a `struct` holding `items` |
| table | a `struct` holding `entries`, a list of `CddlPair(key, value)` in order |
| a map's other entries | a list of `CddlPair(key, value)`, after the named members |
| alias | a `typealias`; `TCodec` checks, encodes and decodes it |
| `uint`, `int` | `UInt64`, `Int64` |
| `float16`, `float32`, `float64` | `Double`, written at the schema's width |
| `tstr` | `String` |
| `bstr` | `[UInt8]` |
| `bool` | `Bool` |
| `T / null` | `T?` (`nil` is null) |
| `null` / `nil` | `CddlNull.null` |
| `any`, an inline choice of types | `CddlItem` |

Every type is `Hashable` and `Sendable`.

## Decode errors

A decode error is a `CddlError` that says where and why (dgtlrift/cddlc#164),
as the other libraries' errors do:

| Property | |
|---|---|
| `path` | where, from the root: `$.steps[1].id` (`.name` or `["a b"]` for a key, `[1]` for an index or integer key) |
| `offset` | the byte offset of the item at `path` in the input |
| `found` | that item, in diagnostic notation: `"x"`, `array(2)`, `h'0102'` |
| `expected` | what was expected there: `an unsigned integer`, `member 'id' (Reading)`, `one of "low" / "high"` |
| `constraint` | the item was the right type, but broke a control (`.le`, `.size`, ...) |
| `attempts` | for a choice: why each alternative didn't decode |

The message names the type and member (`Reading.id: expected an unsigned
integer, got text`).

## iOS and macOS

The package uses only the Swift standard library, so it builds for iOS, iPadOS
and macOS as it is: add it to an Xcode project as a local package, or depend on
it from another package. [`examples/swift-ios`](../../examples/swift-ios) is a
SwiftUI app that does, to copy as a starting point: it decodes, re-encodes and
reports on any of a schema's types, with one file naming them.

Checked with Xcode 27.2 (Swift 6.4.2) on an Apple silicon Mac:

- macOS: `test_build_swift` (28 schemas), `test_build_swift_json` (27) and
  `scripts/interop.sh swift` (28) pass.
- iOS simulator (iPhone 17, iOS 26.0): every reference schema's package, with
  its XCTest tests and, for CBOR, the interop vectors: 55 packages, 893 tests.
  `xcodebuild test -scheme <package> -destination 'platform=iOS Simulator,name=iPhone 17'`
  in a generated package runs them.
- The example app's tests on iOS 26.0 and iOS 18.5.

## Design decisions (dgtlrift/cddlc#173)

- **Swift 5.9 or later.** The package uses Swift 5 language mode, and every
  type is `Sendable`, so it also builds under Swift 6's strict concurrency.
  The build tests compile it with warnings as errors.
- **No Foundation:** bytes are `[UInt8]`, and the runtime parses and prints
  JSON and base64url itself. Without Foundation the package builds the same on
  Linux and Apple platforms, and links nothing extra.
  Embedded Swift isn't a goal: `String` and `Hashable` need the full standard
  library.
- **An emitted runtime, not SwiftCBOR or PotentCodables.** The Java, Lua and
  PHP backends do the same. The runtime has no dependencies, and it controls:
  - each float's width (float16 included, without the `Float16` type, which
    Intel Macs lack);
  - deterministic (dCBOR) order;
  - strict decoding: duplicate keys, text that isn't UTF-8, trailing bytes.
- **Explicit encode and decode, not `Codable`.** Records (CBOR arrays), choices
  told apart by shape, non-text keys and tags don't fit `Codable`'s keyed
  containers. Each type converts to and from a `CddlItem`, which the codec
  writes as CBOR or JSON. JSON writes a byte string as base64url text without
  padding, and has no tags.
- **Struct members that hold the struct again** (`tree = { ? left: tree }`)
  are kept in a `CddlBox`, since a Swift struct can't hold itself. The property
  reads and writes as usual. Choices with values are `indirect` enums.
- **`.regexp` runs on a table, not `NSRegularExpression` or `Regex`.** The
  table is the one `cddlc validate`'s engine builds, so Swift checks a pattern
  exactly as the Rust, C and Lua libraries do, with no Foundation and no
  macOS 13 requirement. A pattern that has no table (a word boundary, or one
  too large) isn't checked, and `cddlc` warns about it.
- **Names:**
  - Members are lowerCamelCase.
  - Keywords get a `_` after them (`class_`).
  - Type names clash with no standard-library type the code uses (`Result_`,
    `String_`).
  - Type names are unique in any case, as macOS's file system needs.

## Interop and the reference application

`cddlc generate -l swift --interop --interop-langs swift` also writes:

- `<schema>-interop/swift/InteropTests.swift`: XCTest tests that decode the
  Rust encoder's vectors, check their values, and encode them back to the same
  bytes. Copy it into `Tests/<Module>Tests/` and run `swift test`;
  `scripts/interop.sh swift` does that for every reference schema.
- `<schema>-interop/swift/refapp/main.swift`: the reference application
  (`docs/interop.md`). Put it in `Sources/refapp/` and add an executable target
  for it to `Package.swift`. `scripts/refapp-matrix.py`,
  `scripts/decode-errors.py` and `scripts/schema-fuzz.py` do that. It has
  `types`, `decode`, `roundtrip` and `batch`, but no `fill` yet.

The package uses no Apple-only API, so CI tests it on Linux; there's no macOS
job yet (#219).
