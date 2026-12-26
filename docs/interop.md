# Reference applications

A reference application is a small CLI, generated beside a language's library
for one schema, with the same interface in every language. Any one can check
the bytes another writes (dgtlrift/cddlc#163, #164).

Today C++, C#, Python, PHP, Go, Java, Node.js, Rust, C, Lua, Dart and Swift have one. They're generated with the interop output:

```bash
cddlc generate schema.cddl -l cpp --interop --interop-langs cpp -o out
# out/<schema>-interop/cpp/refapp.cpp
# out/<schema>-interop/csharp/refapp/{Program.cs, <schema>-cbor.RefApp.csproj}
# out/<schema>-interop/python/refapp.py
# out/<schema>-interop/php/refapp.php   (run from the package: it loads vendor/autoload.php,
#                                        which `composer dump-autoload` writes)
# out/<schema>-interop/go/refapp/main.go (the module's cmd/refapp: go build ./cmd/refapp)
# out/<schema>-interop/java/RefApp.java (beside the package's classes; run with its classpath;
#                                        the same app for Java SE and --java-flavor ee)
# out/<schema>-interop/nodejs/refapp.ts (the package's src/refapp.ts: npx tsc; node dist/src/refapp.js)
# out/<schema>-interop/rust/refapp.rs   (the crate's src/bin/refapp.rs: cargo build --bin refapp)
# out/<schema>-interop/c/refapp.c       (beside the library's test, linked with it)
# out/<schema>-interop/lua/refapp.lua   (LUA_PATH="<package>/src/?.lua;;" lua5.4 refapp.lua)
# out/<schema>-interop/dart/refapp.dart (the package's bin/refapp.dart: dart compile exe bin/refapp.dart)
# out/<schema>-interop/swift/refapp/main.swift (the package's Sources/refapp/, an executable target:
#                                        swift build --product refapp)
```

## Interface

```text
refapp types                                            the CDDL type names it knows
refapp decode    --type T --in x.cbor [--out y.cbor] [--report r.json]
refapp roundtrip --type T --in x.cbor [--out y.cbor] [--report r.json]
refapp batch     --type T --in items.hex [--report r.jsonl]
refapp fill      [--values values.py] [--type T] [--report r.jsonl]   (not yet in Go, Java, Node.js and Swift)
```

- `--type` is the type's CDDL name (`sensor-reading`), whatever the language calls it.
- `decode` decodes one item of `T`, encodes the value again and writes the bytes to
  `--out`. A difference in the bytes is reported, but it isn't an error.
- `roundtrip` does the same, but the bytes must be the same.
- `batch` decodes and re-encodes many items in one process: one item per line of
  `--in`, in hex, and one report per line out, each with the item's `index`. It's
  `decode` for each, and exits with the worst of their codes (dgtlrift/cddlc#281).
- `fill` starts from the serializer instead (dgtlrift/cddlc#281). Its values come
  from `cddlc sample --seed N --count N --as python|csharp|cpp|php` and are built with
  the generated types. Python and PHP read them with `--values`. C# and C++ compile
  them in, as `RefAppValues.cs` in the app's folder or `refapp_values.hpp` beside
  `refapp.cpp`. C# and PHP compare values by their public properties; C++ uses
  `operator==`. Each is encoded, decoded again and compared with the value
  it was built as. The report gives the bytes written (`output`) and the outcome:
  `ok`, `changed`, `decode-error` (of its own bytes) or `encode-error`.
- The report goes to `--report`, or to standard output.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | the outcome is `ok`, or `mismatch` for `decode` |
| 1 | an interop failure: `decode-error`, or `mismatch` for `roundtrip` |
| 2 | a usage error: an unknown command or type, a missing option |
| 3 | a crash: the value decoded, but couldn't be encoded |

## Report

One JSON object, the same in every language
([`interop-report.schema.json`](interop-report.schema.json)):

```json
{
  "language": "cpp",
  "type": "sensor-reading",
  "command": "decode",
  "input": "a36b73656e736f722d74797065…",
  "outcome": "ok",
  "output": "a36b73656e736f722d74797065…"
}
```

| Field | |
|---|---|
| `language` | `cpp`, `csharp`, `python`, `php`, `go`, `java`, `nodejs`, `rust`, `c`, `lua`, `dart` or `swift` |
| `type`, `command` | as given |
| `input` | the bytes read, in hex |
| `outcome` | `ok`, `mismatch` (decoded, but encodes to different bytes), `decode-error`, `constraint-violation` (the item was the right type, but broke a control such as `.le`) or `crash` |
| `output` | the bytes encoded, in hex, when the value decoded and encoded |
| `error.message` | the decoder's or encoder's message |
| `error.path` | where it failed, from the root: `$.steps[1].id` |
| `error.offset` | the byte offset of the item at `path` (CBOR) |
| `error.found` | that item, in diagnostic notation: `"x"`, `array(2)`, `h'0102'` |
| `error.expected` | what the decoder expected there: `an unsigned integer`, `member 'ok' (Step)` |
| `error.attempts` | for a choice: why each alternative didn't decode |

A path's steps are `.name` (or `["a b"]`) for a text key, and `[1]` for an
integer key in a map or an index in an array:

```json
"error": {
  "message": "DecodeError: $.steps[1].id: expected an unsigned integer, found \"x\"",
  "path": "$.steps[1].id",
  "offset": 28,
  "found": "\"x\"",
  "expected": "an unsigned integer"
}
```

Every app gives every field (dgtlrift/cddlc#164),
and for the same input they agree on the outcome, path, offset and item found:
`scripts/decode-errors.py` checks it (below). A quoted key in a path is a JSON string:
`"`, `\` and control characters escaped, every other character as itself
(`$["a b"]`, `$["\n日"]`). Truncated bytes are an exception: C#, Python, PHP and
Go report `well-formed CBOR`, while C++ (nanocbor) reports the item it read so far.
Four rules settle the rest (dgtlrift/cddlc#318):

- **A repeated group's members are items of the array.** In `[* (a: int, b: tstr)]`,
  the second group's `b` is `$[3]`, its index in the array, not `$[1][1]`.
- **A tag's content is at the tag.** When the content is the wrong type
  (`#6.1(uint)` around text), `offset` is the tag's and `found` is the content
  (`"x"`). When the tag itself is wrong, `expected` is `tag 1` and `found` is the
  whole item (`7(1)`).
- **A type or null** (`info-list / null`) reports the type's own error, with its path
  inside the type (`$[0].children[0]`), not the choice's.
- **A key that fits neither a member nor the other entries** (text in
  `{ name: tstr, * int => uint }`) is an unknown member, as in a struct: the path
  names it (`$.zz`), `expected` is `no other members (T)`, and `found` is its value.

`expected` is a type's CDDL text (`uint`)
in C++ and C#, words (`an unsigned integer`) in Python, PHP, Swift, Go and Node.js, and a
choice's alternatives (`one of "low" / "high"`) in PHP and Swift. An attempt's message is
each language's own.

### Checking that they agree

`scripts/decode-errors.py` breaks valid values of each type of a schema (from
`cddlc sample`) a few ways, gives each to every application, and compares their
reports' `outcome` (`decode-error` or `constraint-violation`, dgtlrift/cddlc#356),
`path`, `offset` and `found`:

```bash
scripts/decode-errors.py crates/backend-buildtest/schemas/iot_sensor.cddl \
    --langs python,go,cpp,csharp,php,nodejs
# decode-errors: iot_sensor.cddl, python, go, cpp, csharp, php, nodejs: 103 broken values, ...
```

A value is broken by giving a leaf or container an item of another type, leaving
a map member out, or adding an unknown one. Only bytes every application rejects
are compared.

With `--values`, each leaf also gets other values of its own type: 0 and a large
number, or empty and long text or bytes. Those that `cddlc validate` rejects
break a constraint. When some applications reject them and others take them,
that's a disagreement (dgtlrift/cddlc#342). Values every application takes are
counted, not reported: they break a constraint no language checks, such as `.abnf`.

## Decode errors in the generated libraries

The apps report what each language's generated library gives (dgtlrift/cddlc#164):

| Language | Decode | On failure |
|---|---|---|
| Python | `T.decode(data)` | raises `DecodeError` (a `ValueError`): `path`, `offset`, `found`, `expected`, `constraint`, `attempts` |
| C# | `T.FromCbor(data)` | throws `CborDecodeException` (a `CborContentException`): `Path`, `Offset`, `Found`, `Expected`, `Constraint`, `Attempts` |
| C++ | `decode_bytes(data, len, value, cb, ctx, &error)` | returns -1 and fills `DecodeError`: `path`, `offset` (`has_offset`), `found`, `expected`, `constraint`, `attempts`, `message()` |
| PHP | `T::decode($data)` | throws `Runtime\CddlException` (a `RuntimeException`): `path`, `offset`, `found`, `expected`, `constraint`, `attempts` |
| Go | `DecodeT(data)` | returns a `*DecodeError`: `Path`, `Offset` (`HasOffset`), `Found`, `Expected`, `Constraint`, `Attempts` |
| Node.js | `decodeT(data)` | throws `DecodeError` (an `Error`): `path`, `offset`, `found`, `expected`, `constraint`, `attempts` |
| Java | `T.decode(data)` | throws `Cddl.DecodeError` (an `IllegalArgumentException`): `path`, `offset`, `found`, `expected`, `constraint`, `attempts` |
| Rust | `cddlc_runtime::errors::decode::<T>(data)` | returns `Err(DecodeFailure)`: `path`, `offset`, `found`, `expected`, `constraint` |
| C | `pfx_t_decode(&dec, &v, cb, ctx)` | returns < 0; then `pfx_decode_error(buf, len, &err)` fills `pfx_decode_error_t`: `path`, `offset` (`has_offset`), `found`, `expected`, `constraint` (`pfx_decode_error_reset()` first) |
| Lua | `M.T.decode(data)` | raises an error; `M.decode_error(err)` gives `path`, `offset`, `found`, `expected`, `constraint` |
| Dart | `T.decode(bytes)`, `decodeT(bytes)` for a typedef | throws `DecodeError` (an `ArgumentError`): `path`, `offset`, `found`, `expected`, `constraint` |
| Swift | `T.decode(bytes)`, `TCodec.decode(bytes)` for an alias | throws `CddlError`: `path`, `offset`, `found`, `expected`, `constraint`, `attempts` |

Each language's README has the details. In C++, `CDDLC_NO_DECODE_ERRORS` leaves the
path out, for targets without `thread_local` storage. In Go, the error is relative
to each item as it's decoded, and the item it's in adds its step on the way out
(`within`); `DecodeT` finds the offset. Java works the same way: each member, item
and entry is read inside `Cddl.step`, which adds its step, and `T.decode` finds the
offset (`Cddl.decodeAs`). Node.js's JSON
decoder doesn't either: its errors name the member, as before.

## Test instances

`scripts/instances.py` writes a stored set of values for every type of a
schema, valid and invalid, that any language's application can decode on any
machine (dgtlrift/cddlc#165):

```bash
scripts/instances.py crates/backend-buildtest/schemas/records.cddl --out target/instances/records \
    [--types shape,point] [--seed 1] [--count 10] [--negatives 5]
# instances: records.cddl: 7 types, 75 valid, 35 invalid: target/instances/records/instances.json
```

- **Valid instances:** the minimal value (`cddlc sample --minimal`), then one from each seed,
  `--seed` to `--seed + --count - 1` (`cddlc sample --seed`). These cover each choice
  alternative, optional members present and absent, repeat counts past the minimum, and numbers
  and text at their edges. Each distinct value is kept once.
- **Invalid instances:** valid ones broken one way each. A leaf or container gets an item of
  another type, a map member is left out, or an unknown member is added
  (`scripts/decode-errors.py`'s breakages). Each is kept only if `cddlc validate` rejects it.
  At most two come from any one valid value. Every decoder must reject them.
- **Each instance** has its CBOR (hex), its diagnostic notation, and, where JSON can hold it,
  `cddlc sample --format json`'s description. The JSON drops tags, so the CBOR is what's
  compared. Each instance also has the seed it came from (null for the minimal value).
- **The set** records the schema's path (with `/`), its SHA-256 and size, and the cddlc that
  made it. The same schema, seeds and cddlc give the same file on every platform.

A type `cddlc sample` has no value of (a group rule, say) is listed under `skipped`, with
the reason.

## The matrix

`scripts/refapp-matrix.py` builds each language's application for one schema
and checks them against each other:

```bash
scripts/refapp-matrix.py crates/backend-buildtest/schemas/iot_sensor.cddl \
    --langs cpp,csharp,python,php,go,java
# refapp matrix: iot_sensor.cddl, cpp, csharp, python, php, go, java: 180 ok
```

`java-ee` is Java's application built on the library generated with
`--java-flavor ee`, which carries Jakarta Bean Validation annotations
(dgtlrift/cddlc#341). It's in the default languages of `refapp-matrix.py`,
`decode-errors.py` and `schema-fuzz.py`, beside `java`.

For each type that every application knows and `cddlc sample` can give a value
of:

1. each application decodes the sample and encodes it again;
2. every other application decodes those bytes.

Each result is one of:

- `ok`: the bytes came back the same;
- `equal-except-encoding`: the same value, encoded differently (integer or float
  width, length form, key order);
- `different`, with the first path where the values differ;
- `decode-error` or `crash`, with the application's message.

The results are written to `matrix.json` in the working directory (`--work`, or
a new temporary one). The script exits 0 when every result is `ok` or
`equal-except-encoding`, and 1 otherwise. It needs cbor2, the Python backend's
runtime, and each language's toolchain.

Across the build-test schemas, C++, C#, Python and PHP agree byte for byte on
every type.

## The cross-language matrix over test instances

`scripts/interop-matrix.py` runs every language over a schema's stored test
instances (above), then every language over what every other one wrote
(dgtlrift/cddlc#166). `scripts/interop-matrix.sh` does it for every reference
schema:

```bash
scripts/interop-matrix.sh [-o DIR] [--import DIR] [lang ...]
# == records: ok (records.cddl on macos-arm64: 11 decoders, 11 encoders, 9075 ok, 0 failures: ...)
scripts/interop-matrix.py target/instances/records --langs cpp,python,go [--work DIR] [--export DIR] [--import DIR]
```

1. **Encode:** each language decodes every valid instance and encodes it again
   (`refapp batch`). The invalid instances must be rejected (`decode-error` or
   `constraint-violation`).
2. **Decode:** every language decodes the bytes each of the others wrote, and
   encodes them again.

Each (encoder, decoder, instance) gets a verdict:

- `ok`: the bytes came back the same.
- `equal-except-encoding`: the same value, encoded otherwise (integer or float width, length
  form, key order). This passes, and the report counts it (≈).
- `different`, with the first path where the values differ.
- `decode-error` (or `constraint-violation`) or `crash`, with the decoder's error.
- `skipped`: the decoder doesn't know the type, or the encoder wrote nothing.

An invalid instance a language takes is `accepted`, and that is a failure.

**Encoders and decoders are named `<language>@<platform>`** (`python@linux-x86_64`). The
platform is named as `scripts/test-all.sh` names it, or as `--platform` (or `CDDLC_PLATFORM`)
gives it. `--export DIR` writes each language's encodings to `DIR/<language>@<platform>.json`.
Another machine's `--import DIR` adds them as rows: its languages' bytes, decoded by this
machine's languages. They're compared only when made from the same instances (the schema's
SHA-256 and the seeds); a set made from others is listed as not compared.

**The report** is `matrix.md` and `matrix.json` in the work directory. Rows are encoders, with
the instances first, and columns are this machine's decoders. A failing cell counts its
failures. Each failure is listed with the type, the instance's seed, the bytes and the
decoder's error (path, offset, found, expected), so it can be replayed with `refapp decode`.
The last row counts the invalid instances each decoder rejected.

**`--dcbor`** (`CDDLC_MATRIX_DCBOR=1` for the `.sh`) generates every library with `--dcbor`.
Every language must then write the same bytes for each instance, and a decoder must give back
the encoder's bytes exactly. `equal-except-encoding` becomes a failure (`not-canonical`).
Encodings made with `--dcbor` are compared only with others made with it.

`interop-matrix.sh` writes `DIR/summary.md`, one line per schema. Each schema's report is in
`DIR/<schema>/`, its instances in `DIR/instances/<schema>/`, and its encodings in
`DIR/encodings/<schema>/`. `CDDLC_INTEROP_SCHEMAS` picks schemas, as for
`scripts/interop.sh`. `CDDLC_MATRIX_SEED` and `CDDLC_MATRIX_COUNT` (default 1 and 10) pick
the seeds. Both scripts exit 0 when everything passes, 1 on a failure, and 2 on a usage error.

`scripts/interop.sh` stays: it runs each language's own test framework over vectors in the
generated packages. This matrix covers many more values, and decodes data each language wrote.

## Fuzzing any schema, including one kept outside the repository

`scripts/schema-fuzz.py` tests cddlc and the generated code against any CDDL
schema, with random values (dgtlrift/cddlc#281):

```bash
scripts/schema-fuzz.py --cddl /path/outside/repo/product.cddl \
    [--include-dir DIR] [--langs cpp,csharp,python,php,go,java] [--types T1,T2] \
    [--seed N] [--count 50] [--work DIR] [--redact]

# In the test runner: a schema-fuzz group, part of a full run when this is set.
CDDLC_EXTERNAL_SCHEMAS=/path/a.cddl:/path/b.cddl scripts/test-all.sh
```

It needs a built cddlc (`cargo build`), cbor2 >= 6 for the Python that runs it,
and each language's toolchain. Python with cbor2 is easiest in a virtual
environment:

```bash
python3 -m venv ~/.venvs/cddlc && ~/.venvs/cddlc/bin/pip install 'cbor2>=6.0' pytest
export CDDLC_PYTHON=~/.venvs/cddlc/bin/python
```

If the Python running the script lacks cbor2 but `CDDLC_PYTHON` has it, the script
runs again with `CDDLC_PYTHON`; otherwise it prints these commands and exits 2.
A language whose toolchain is missing is skipped, with the commands that install
it (from `cddlc-toolchains --check`). `scripts/refapp-matrix.py` does the same.

The schema is only read from the path given; nothing is copied into the source
tree. The work directory is a new temporary one by default. A work directory
inside the repository must be under `target/`, which git ignores.

For each language, it generates the library and its reference application and
builds it. For each type, it asks `cddlc sample --seed N --count N` for random
values that validate against the schema: every choice alternative, optional
members present and absent, repeat counts past the minimum, and numbers and
text at their edges. Then:

1. each language decodes each value and encodes it again (`refapp batch`);
2. bytes that aren't the original data are checked with `cddlc validate`;
3. every other language decodes each language's bytes;
4. the serializer first: in C++, C#, Python and PHP,
   values from `cddlc sample --as LANG` are built with the generated types, then
   encoded, decoded and compared with what they were built as. Their bytes are
   checked with `cddlc validate` and decoded by every other language.
   `--no-fill` leaves this step out.

Each failure is classified by where it happened:

| Class | What happened | Likely fault |
|---|---|---|
| `generate` | cddlc refused the schema for a language | the schema, or a cddlc limitation |
| `build` | the generated code didn't compile | the generated code |
| `start` | the reference app built, but doesn't run (it can't list its types) | the generated code, or its runtime library |
| `no-types` | no type to fuzz: none that every language has, or none of `--types` | the run's options, or the generated code |
| `sample` | cddlc couldn't make a valid value of a type | the schema, or cddlc's sampler |
| `decode` | a valid value didn't decode | the deserializer, or its runtime library |
| `encode` | a decoded value didn't encode | the serializer, or its runtime library |
| `invalid-output` | the bytes written fail `cddlc validate` | the serializer |
| `changed` | decoded and encoded, but the data changed | the serializer or the deserializer |
| `interop` | one language's bytes don't decode the same in another | one side or the other, both named |
| `every-language` | every language fails the same value | likely the schema or cddlc: something cddlc should have warned about |

`DIR/report.md` and `DIR/report.json` give each finding's type, seed and
language. Where relevant they also give:

- the value (diagnostic notation) and its bytes;
- the decode error (path, offset, item found, what was expected);
- the bytes written;
- commands that replay it: the value from its seed, and one language's
  `refapp decode`, to run under a debugger.

A failing value is shrunk to the smallest one that still validates and still
fails the same way in the same language. Each round tries removing a map entry
or an array item, emptying or halving text and bytes, moving integers toward 0
and 1, zeroing floats at their width, and shrinking inside tags, and keeps the
smallest candidate that's still a failure. The report shows the smallest value
and its bytes next to the original. This covers findings within one language
from the decode-first steps (`decode`, `encode`, `changed`, `invalid-output`),
up to 10 per run; `--no-shrink` turns it off.

`--redact` also writes `report-redacted.md` and `report-redacted.json`. These
keep the classes, languages, seeds and the shape of each path, but no type or
member names, values, bytes or messages, so they can go in a public issue.
The script exits 0 when nothing failed, 1 when there are findings, and 2 on a
usage error.

cddlc refuses a whole schema when one of its rules isn't supported, so a
`generate` finding stops that language's run; the message names the rule.
