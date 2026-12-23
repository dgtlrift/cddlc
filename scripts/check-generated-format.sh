#!/usr/bin/env bash
# Generated code and the language's formatter: cddlc's Go is as gofmt writes
# it; its Rust, Python and TypeScript carry the formatter's own exemption
# (a rustfmt.toml, `# fmt: off`, a .prettierignore), so `cargo fmt`, black and
# prettier run over a project leave them as cddlc writes them.
#
# Generates every reference schema (crates/backend-buildtest/schemas) for Go,
# Rust, Python, Node.js and Zod in each format, and the interop harnesses and
# reference apps, then checks each with:
#
#   gofmt -l                  nothing listed
#   rustfmt --check           every .rs file
#   black --check             every .py file      ($PYTHON -m black)
#   prettier --check .        in each TypeScript package  ($PRETTIER)
#
# and, when typos (https://github.com/crate-ci/typos) is installed, its
# spelling check over every language's code for every reference schema
# (dgtlrift/cddlc#334): a misspelling in an emitter, caught once.
#
# Usage: scripts/check-generated-format.sh
#   PYTHON    a Python with black (default: python3)
#   PRETTIER  the prettier command (default: npx --no-install prettier)
set -euo pipefail

cd "$(dirname "$0")/.."
PYTHON=${PYTHON:-python3}
PRETTIER=${PRETTIER:-npx --no-install prettier}

cargo build -q -p cddlc
cddlc=$PWD/target/debug/cddlc
out=target/generated-format
rm -rf target/generated-format
mkdir -p "$out"

for schema in crates/backend-buildtest/schemas/*.cddl; do
    name=$(basename "$schema" .cddl)
    for spec in go:cbor go:json rust:cbor rust:json python:cbor python:json \
        nodejs:cbor nodejs:json zod:json; do
        lang=${spec%%:*} format=${spec##*:}
        # A schema a backend can't write in a format is skipped here: the
        # build tests say which (backend-buildtest).
        "$cddlc" generate "$schema" -l "$lang" --format "$format" \
            -o "$out/$name-$lang-$format" >/dev/null 2>&1 || true
    done
    "$cddlc" generate "$schema" --interop --format cbor -o "$out/$name-interop" \
        >/dev/null 2>&1 || true
done

failed=0

echo "check-generated-format: gofmt"
unformatted=$(gofmt -l "$out")
if [ -n "$unformatted" ]; then
    echo "$unformatted"
    echo "  gofmt would change these files"
    failed=1
fi

echo "check-generated-format: rustfmt"
# find -exec ... {} +, not xargs -r (GNU; older macOS lacks it): no files, no run.
if ! find "$out" -name '*.rs' -exec rustfmt --edition 2021 --check {} + >/dev/null; then
    echo "  rustfmt would change generated Rust (is its crate's rustfmt.toml there?)"
    failed=1
fi

echo "check-generated-format: black"
if ! find "$out" -name '*.py' -exec "$PYTHON" -m black --check -q {} +; then
    echo "  black would change generated Python (is its '# fmt: off' there?)"
    failed=1
fi

echo "check-generated-format: prettier"
while IFS= read -r -d '' pkg; do
    dir=$(dirname "$pkg")
    case "$dir" in */node_modules/*) continue ;; esac
    if ! (cd "$dir" && $PRETTIER --check . >/dev/null 2>&1); then
        echo "  prettier would change $dir (is its .prettierignore there?)"
        failed=1
    fi
done < <(find "$out" -name package.json -print0)

if command -v typos >/dev/null 2>&1; then
    echo "check-generated-format: typos"
    for schema in crates/backend-buildtest/schemas/*.cddl; do
        name=$(basename "$schema" .cddl)
        for lang in c cpp csharp java lua dart php swift json-schema; do
            "$cddlc" generate "$schema" -l "$lang" -o "$out/$name-$lang" >/dev/null 2>&1 || true
        done
    done
    if ! typos --config _typos.toml "$out"; then
        echo "  typos found misspellings in generated code (or add a word to _typos.toml)"
        failed=1
    fi
else
    echo "check-generated-format: typos not installed, skipped (cargo install typos-cli)"
fi

# $(( )): BSD wc pads its count with spaces.
counts="$(( $(find "$out" -name '*.go' | wc -l) )) Go, $(( $(find "$out" -name '*.rs' | wc -l) )) Rust, $(( $(find "$out" -name '*.py' | wc -l) )) Python, $(( $(find "$out" -name package.json | wc -l) )) TypeScript packages"
if [ "$failed" -ne 0 ]; then
    echo "check-generated-format: FAILED ($counts)"
    exit 1
fi
echo "check-generated-format: ok ($counts)"
