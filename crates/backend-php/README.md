# backend-php

Generates a Composer package from an `IrModule`: a PHP class (or enum) per
CDDL type, the package's own CBOR or JSON codec, and PHPUnit roundtrip tests.
It has **no runtime dependencies**. It requires PHP 8.1 or later on a 64-bit
build, with `ext-mbstring`.

## Position in the pipeline

```mermaid
flowchart LR
    A["cddlc-ir\nIrModule"] --> B["cddlc-codegen\nBackend trait"]
    B --> C["backend-php\n(this crate)"]:::active
    C --> D["📁 composer.json\n📁 src/*.php\n📁 tests/RoundtripTest.php"]
    classDef active fill:#d4edda,stroke:#28a745
```

## Generated output layout

```
<output>/<module>-cbor/
  composer.json             # PSR-4 autoload of the namespace; PHPUnit for the tests
  phpunit.xml.dist
  src/<Type>.php            # one class (or enum) per CDDL type
  src/Runtime/Item.php      # the item model
  src/Runtime/Nil.php       # CDDL null
  src/Runtime/CddlException.php
  src/Runtime/R.php         # checks, and the CBOR (or JSON) codec
  tests/RoundtripTest.php
```

The namespace is the module name in PascalCase (`iot-sensor` → `IotSensor`),
or `--namespace` (`acme.iot` → `Acme\Iot`).

```bash
cddlc generate schema.cddl -l php -o generated/
cd generated/<module>-cbor
composer install
vendor/bin/phpunit
```

## Usage

```php
use IotSensor\SensorReading;
use IotSensor\SensorType;

$reading = new SensorReading(sensorType: SensorType::Temperature, value: 21.5);
$bytes = SensorReading::encode($reading);          // throws CddlException if it breaks a constraint
$back = SensorReading::decode($bytes);             // throws CddlException on invalid input
```

Every type `T` has static `T::validate($v)`, `T::encode($v)`, `T::decode($data)`,
and `T::toRaw($v)` / `T::fromRaw($item)` to and from the runtime's `Item`.
Errors are `Runtime\CddlException`. Their message says where: the type and
member (`Holder.temp: value must be >= -40 and <= 85`).

| CDDL | PHP |
|---|---|
| map or record (struct) | a `final class` with a public property per member, set with named arguments; optional members are `null` when absent |
| choice of text literals only | a backed `enum T: string` (`SensorType::Temperature`) |
| choice of integer literals only | a backed `enum T: int` |
| any other choice | a `final class` with `kind` and `value`, made by a static constructor per variant (`Shape::circle($c)`) |
| array | a `final class` holding `$items`, a list |
| table | a `final class` holding `$entries`: a PHP array from key to value, or a list of `[key, value]` pairs when the keys aren't plainly integers or strings |
| alias | the plain PHP value; the class `T` checks, encodes and decodes it |
| `uint`, `int` | `int` |
| `float16`, `float32`, `float64` | `float`, written at the schema's width |
| `tstr`, `bstr` | `string` (the schema says which) |
| `bool` | `bool` |
| `null` / `nil` | `Runtime\Nil::Null` |
| `any` | `Runtime\Item` |

## Decode errors

A decode error is a `Runtime\CddlException` that says where and why
(dgtlrift/cddlc#164), as the C++, C# and Python libraries' do:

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

## Interop and the reference application

`cddlc generate -l php --interop --interop-langs php` also writes:

- `<schema>-interop/php/InteropTest.php`: PHPUnit tests that decode the Rust
  encoder's vectors, check their values, and encode them back to the same
  bytes. `scripts/interop.sh php` runs them for every reference schema.
- `<schema>-interop/php/refapp.php`: the reference application
  (`docs/interop.md`). Copy it into the package and run `composer
  dump-autoload` there; `scripts/refapp-matrix.py` and `scripts/schema-fuzz.py`
  do that. Its `fill` reads values from `cddlc sample --as php`.

## Design decisions (dgtlrift/cddlc#172)

- **PHP 8.1 or later, 64-bit:** for enums, readonly properties, `never` and
  `array_is_list`, and for 64-bit integers. PHPUnit 10 needs 8.1 too. CI tests
  at 8.1; Ubuntu 24.04 and Debian 12 ship 8.3 and 8.2.
- **An emitted runtime, not `spomky-labs/cbor-php`:** as in the Java and Lua
  backends. It has no dependencies, and it controls each float's width,
  deterministic (dCBOR) order, and strict decoding (duplicate keys, text that
  isn't UTF-8, trailing bytes).
- **A value model:** as in the Python, Java and Lua backends, each type converts to
  and from an `Item`, which the codec writes as CBOR or JSON. JSON writes a
  byte string as base64url text without padding, and has no tags.
- **Text and bytes are both `string`:** a member's schema type says which, so
  no wrapper is needed. Text is checked as UTF-8 (`mb_check_encoding`) when
  it's encoded and when it's decoded. Where the type doesn't say (`any`, an
  inline choice of types), a value is an `Item`.
- **A `uint` above `PHP_INT_MAX`** is held as its 64-bit pattern, a negative
  `int`, as the Lua backend does. Comparisons with its bounds are unsigned;
  `sprintf('%u', $n)` prints it. In an inline choice of types, such a value stays
  an `Item`, so it isn't read back as a negative integer.
- **CDDL null is `Nil::Null`,** so that PHP's own `null` can always mean
  "absent". An optional member that may be null (`? gone: nil`,
  `? x: int / null`) keeps a null that's there (dgtlrift/cddlc#268).
- **A choice of only text, or only integer, literals is a backed enum;** any
  other choice is a class with a `kind`, as in Lua. Decoding tries the choice's
  own literals, then the alternative whose kind the item has, then each named
  alternative in turn (dgtlrift/cddlc#298).
- **Names:** a type's class is PascalCase, with a `_` after a PHP reserved word
  (`List_`). A type whose class name another type already has gets a number
  after it (`eid` and the socket `$eid` are `Eid` and `Eid2`). A member is
  camelCase, with an `m` before a leading digit (`m2nd`).
- **Constraints:** `.size`, the ranges, `.eq` / `.ne`, `.bits` and `.regexp`
  are checked when a value is encoded and when it's decoded. `.regexp` uses
  PCRE and matches the whole text. `.cbor`, `.cborseq` and the text encodings
  aren't checked yet.

## Testing

`backend-buildtest`'s `test_build_php` and `test_build_php_json` generate every
reference schema, run `php -l` on each file, then `composer install` and
PHPUnit. `cddlc-toolchains --check php` reports what's missing, with install
commands for the host.
