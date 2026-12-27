# Checking cddlc against other CDDL tools

Every interop vector, sample and test instance comes from cddlc itself. When cddlc is wrong,
every language agrees with it, and no test notices (#147: eight backends wrote `null` as the
text `"null"`). `scripts/cross-validate.py` asks CDDL tools that share no code with cddlc
whether cddlc's instances are right (#162).

## Running it

```sh
# Instances for each reference schema (scripts/instances.py, #165)
for s in crates/backend-buildtest/schemas/*.cddl; do
  scripts/instances.py "$s" --out "inst/$(basename "$s" .cddl)" --count 5
done

# Check them with every tool it finds, and let the gem generate 10 values per type
CDDL_RS=~/.cargo/bin/cddl CDDL_RB=$(gem contents cddl | grep 'bin/cddl$') \
  scripts/cross-validate.py inst/*/instances.json --generate 10 --json report.json
```

Each tool gets each valid and invalid instance. It must accept the valid ones and reject
the invalid ones; any other verdict prints a `DISAGREE` line with the instance's
diagnostic notation. With `--generate N`, the cddl gem also writes N values of every type
and `cddlc validate --edn` must accept each one. The script exits 1 when anything
disagrees.

The tools:

| Tool | Install | License | Validates | Generates |
|---|---|---|---|---|
| [anweiss/cddl](https://github.com/anweiss/cddl) 0.10.7 (Rust) | `cargo install cddl` | MIT | CBOR, JSON | no |
| [cabo/cddl](https://github.com/cabo/cddl) 0.12.14 (Ruby gem, by RFC 8610's author) | `gem install cddl` | MIT | CBOR, JSON | CBOR diagnostic, JSON |
| [zcbor](https://github.com/NordicSemiconductor/zcbor) 0.9.3 (Python) | `pip install zcbor` | Apache-2.0 | CBOR, YAML, JSON | C code |

Both anweiss/cddl and the gem name their command `cddl`, so give each one's path in its own
variable. Both check a value against a schema's first rule, so each type is checked against
a copy of the flattened schema (`cddlc flatten`) that starts with `cddlc-check-root = TYPE`.
anweiss/cddl exits 0 even when a value fails, so the script reads its verdict from its
output.

## What they found

32 reference schemas, 733 valid and 526 invalid instances:

| Tool | Valid accepted | Invalid rejected | Couldn't say |
|---|---|---|---|
| cddlc | 733 | 526 | 0 |
| anweiss/cddl | 587 | 507 | 65 |
| cddl gem | 501 | 497 | 82 |
| zcbor | 66 | 48 | 1139 |

cddlc accepted 1208 of the 1220 values the gem generated.

**Bugs in cddlc** (instances where the other tools agreed and cddlc was wrong):

- #519: a tag inside a tag lost the outer one. `#6.55801(#6.1668547250('BOR'))` was
  handled as `#6.1668547250('BOR')` in validation, samples and every backend. Both
  anweiss/cddl and the gem rejected cddlc's sample, and cddlc rejected all 10 of the
  gem's values.
- #521: a record with two optional members was read by counting. In
  `[context, body, ? sign, aad, payload, ? other]`, a value with `other` but no `sign` was
  rejected. The gem generated two such values.

**Gaps in the tools** (cddlc is right; checked against RFC 8610):

- Neither anweiss/cddl nor the gem backtracks over an optional array member:
  `[? a: tstr, b: tstr, * c: uint]` rejects `["x"]`, and `signed`/`countersigned` reject a
  value whose optional `bstr` is absent.
- anweiss/cddl compares a float with an integer literal as unequal (`float32 .gt 0` rejects
  `1e-9`), wants tag 0's text to be an RFC 3339 date where CDDL's `tdate = #6.0(tstr)`
  says only text, and accepted three invalid `recursive.cddl` values. Its rejections in
  `text_keys`, `several_keys`, `other_keys` and `rfc9165_9682` aren't analysed yet.
- The gem can't parse `choice_shapes.cddl`, `aliases.cddl` or
  `inline-enum-in-group-after-comment.cddl`, and fails on `reserved_names.cddl`. It also
  judges a float's width by its value, not its encoding.
- zcbor rejects bareword map keys (`id: uint`), which most schemas use, so it can say little
  about them.

## Recommendation

- **The validator for the matrix (#167): anweiss/cddl.** It reads the most schemas, says
  where a value fails, and installs with `cargo` in CI, which already has Rust. Its known
  gaps (above) belong on a list of expected disagreements, so the matrix reports only new
  ones.
- **A second check and a second source of instances: the cddl gem.** Its `generate` writes
  values cddlc didn't choose, which is how #519 and #521 were found. It needs Ruby in CI.
- zcbor isn't worth running on these schemas until it reads bareword keys.
- Not evaluated yet: cddl-cat and Google's cddlconv.
