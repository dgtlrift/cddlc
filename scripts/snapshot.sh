#!/usr/bin/env bash
# The same bytes on every platform (dgtlrift/cddlc#217): generate every
# reference schema for every language, format and option set that changes the
# output, and list each file's SHA-256, so two platforms' lists can be compared.
#
# Usage: scripts/snapshot.sh [-c cddlc] DIR          write DIR/manifest.txt
#        scripts/snapshot.sh --compare DIR DIR ...   compare the first with each
#                                                    of the others
#
# DIR/tree/<schema>/<variant>/ holds what `cddlc generate` wrote, for variants
# such as rust-cbor, c-json, c-cbor-zcbor, java-ee-json, interop and
# interop-dcbor. Each variant's exit status and messages are kept too
# (status.txt, messages.txt), so a schema that fails on one platform only shows
# up. DIR/manifest.txt lists `<sha256>  <path>` for every file, sorted, and
# DIR/tree.tar.gz holds the tree packed (~10 MB), to keep or send elsewhere.
#
# The interop vectors (interop/<schema>-interop/vectors.cbor and .json) are
# the encodings: each language's interop harness (scripts/interop.sh) decodes
# them and re-encodes every value byte for byte, so when the vectors match
# across platforms and the harnesses pass on each, every language encodes
# alike on every platform.
#
# The schemas are given by their path from the repository's root, as on every
# platform, and CDDLC_REPRODUCIBLE is set, so the headers name no commit,
# branch or remote: two checkouts of the same sources give the same bytes.
#
# Exit status: 0 when written (or, with --compare, when every list matches the
# first), 1 otherwise.
set -euo pipefail

cd "$(dirname "$0")/.."

if [[ "${1:-}" == --compare ]]; then
    shift
    (( $# >= 2 )) || { echo "usage: scripts/snapshot.sh --compare DIR DIR ..." >&2; exit 2; }
    first="$1"; shift
    [[ -s "$first/manifest.txt" ]] || { echo "snapshot: no manifest in $first" >&2; exit 1; }
    rc=0
    for other in "$@"; do
        if [[ ! -s "$other/manifest.txt" ]]; then
            echo "snapshot: no manifest in $other"
            rc=1
            continue
        fi
        if cmp -s "$first/manifest.txt" "$other/manifest.txt"; then
            echo "snapshot: $other: same bytes as $first ($(wc -l <"$first/manifest.txt" | tr -d ' ') files)"
            continue
        fi
        rc=1
        # Paths whose hash differs, or that only one side has.
        differ="$(join -j 2 -a 1 -a 2 -e - -o 0,1.1,2.1 \
            <(LC_ALL=C sort -k2 "$first/manifest.txt") <(LC_ALL=C sort -k2 "$other/manifest.txt") \
            | awk '$2 != $3 { if ($2 == "-") s = "only in the second"; else if ($3 == "-") s = "only in the first"; else s = "differs"; print s ": " $1 }')"
        echo "snapshot: $other differs from $first in $(printf '%s\n' "$differ" | wc -l | tr -d ' ') file(s):"
        printf '%s\n' "$differ" | sed 's/^/  /' | head -50
        # The first few that both have, line by line, when both trees are here.
        if [[ -d "$first/tree" && -d "$other/tree" ]]; then
            printf '%s\n' "$differ" | sed -n 's/^differs: //p' | head -3 | while read -r f; do
                echo "--- $first/tree/$f"
                echo "+++ $other/tree/$f"
                # cat -v: a CR shows as ^M.
                diff "$first/tree/$f" "$other/tree/$f" | cat -v | head -20 || true
            done
        fi
    done
    exit $rc
fi

cddlc=""
if [[ "${1:-}" == -c ]]; then cddlc="${2:?-c needs the cddlc binary}"; shift 2; fi
dir="${1:?usage: scripts/snapshot.sh [-c cddlc] DIR}"
if [[ -z "$cddlc" ]]; then
    cddlc=target/debug/cddlc; [[ -f "$cddlc.exe" ]] && cddlc+=.exe   # Windows
fi
[[ -x "$cddlc" ]] || { echo "snapshot: no cddlc at $cddlc (cargo build)" >&2; exit 1; }
mkdir -p "$dir"
dir="$(cd "$dir" && pwd)"
[[ -e "$dir/tree" ]] && { echo "snapshot: $dir/tree exists; give a new directory" >&2; exit 1; }
mkdir "$dir/tree"
export CDDLC_REPRODUCIBLE=1

# Each variant: its name, then its options.
variants() {
    local lang fmt
    for lang in rust c cpp csharp nodejs python dart go java lua php swift zod json-schema; do
        for fmt in cbor json; do echo "$lang-$fmt -l $lang --format $fmt"; done
    done
    echo "java-ee-cbor -l java --java-flavor ee"
    echo "java-ee-json -l java --java-flavor ee --format json"
    echo "rust-cbor-ciborium -l rust -r ciborium"
    echo "rust-cbor-cbor4ii -l rust -r cbor4ii"
    echo "rust-cbor-no-std -l rust --no-std"
    echo "c-cbor-tinycbor -l c -r tinycbor"
    echo "c-cbor-zcbor -l c -r zcbor"
    echo "rust-cbor-dcbor -l rust --dcbor"
    echo "c-cbor-dcbor -l c --dcbor"
    echo "interop -l rust --interop"
    echo "interop-dcbor -l rust --interop --dcbor"
}

n=0
for schema in crates/backend-buildtest/schemas/*.cddl; do
    name="$(basename "$schema" .cddl)"
    while read -r variant opts; do
        out="$dir/tree/$name/$variant"
        mkdir -p "$out"
        # shellcheck disable=SC2086
        if "$cddlc" generate "$schema" $opts -o "$out/files" >"$out/stdout" 2>"$out/stderr"; then rc=0; else rc=$?; fi
        echo "$rc" >"$out/status.txt"
        # The messages, without the paths written (they name this directory).
        cat "$out/stdout" "$out/stderr" | grep -v '^cddlc: wrote ' >"$out/messages.txt" || true
        rm -f "$out/stdout" "$out/stderr"
        n=$((n + 1))
    done < <(variants)
done

# In batches (a process per file is slow on Windows); the paths have no spaces.
(cd "$dir/tree" && find . -type f | sed 's|^\./||' | LC_ALL=C sort | xargs sh -c 'if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@"; else shasum -a 256 "$@"; fi' sh) \
    | sed 's/ \*/  /' >"$dir/manifest.txt"
# From inside the directory: GNU tar takes `D:/...` (Windows) for host:path.
(cd "$dir" && tar -czf tree.tar.gz tree)
echo "snapshot: $dir/manifest.txt ($n generations, $(wc -l <"$dir/manifest.txt" | tr -d ' ') files)"
