#!/usr/bin/env bash
# Generate the Swift package the app builds against, from schema.cddl (or the
# schema given), into Generated/CddlSchema. The module is always `CddlSchema`
# (--namespace), so the Xcode project and the app's imports never change; only
# CddlcReferenceApp/SchemaBinding.swift names the schema's types.
#
# Usage: ./generate.sh [schema.cddl] [cddlc binary]
#   The binary defaults to `cddlc` on PATH, else the repository's target/debug/cddlc.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
schema="${1:-$here/schema.cddl}"
cddlc="${2:-}"
if [[ -z "$cddlc" ]]; then
    if command -v cddlc >/dev/null 2>&1; then
        cddlc="$(command -v cddlc)"
    else
        cddlc="$here/../../target/debug/cddlc"
    fi
fi
if [[ ! -x "$cddlc" ]]; then
    echo "cddlc not found: install it (cargo install cddlc) or build it (cargo build -p cddlc)" >&2
    exit 1
fi

out="$(mktemp -d "${TMPDIR:-/tmp}/cddlc-swift-ios.XXXXXX")"
if ! "$cddlc" generate "$schema" -l swift --namespace CddlSchema -o "$out" >"$out.log" 2>&1; then
    cat "$out.log" >&2
    exit 1
fi
pkg="$(dirname "$(find "$out" -maxdepth 2 -name Package.swift | head -1)")"

mkdir -p "$here/Generated"
if [[ -d "$here/Generated/CddlSchema" ]]; then
    mv "$here/Generated/CddlSchema" "$out/previous"
fi
mv "$pkg" "$here/Generated/CddlSchema"
echo "generated $here/Generated/CddlSchema from $schema"
