#!/usr/bin/env bash
# The cross-language matrix for every reference schema (dgtlrift/cddlc#166):
# scripts/instances.py makes each schema's test instances, and
# scripts/interop-matrix.py runs every language over them, then every language
# over what every other wrote. Languages whose toolchain is missing are left
# out, and say how to install it.
#
# Usage: scripts/interop-matrix.sh [-o DIR] [--import DIR] [lang ...]
#   -o DIR        where the run goes (default: target/interop-matrix/<time>-<pid>)
#   --import DIR  another run's DIR (or its encodings/): its languages'
#                 encodings are decoded here too, as <lang>@<its platform>
#                 (dgtlrift/cddlc#218); repeatable
#   lang ...      the languages (default: all of them)
#
#   CDDLC_INTEROP_SCHEMAS  only these schemas (names without .cddl, separated
#                          by commas), as for scripts/interop.sh
#   CDDLC_MATRIX_SEED      the first seed (default 1); CDDLC_MATRIX_COUNT
#                          seeded values per type (default 10)
#   CDDLC_PLATFORM         this machine's label (default <os>-<arch>)
#   CDDLC_MATRIX_DCBOR     set: every library with --dcbor, and every language
#                          must write the same bytes
#
# DIR/<schema>/matrix.md and matrix.json are each schema's report,
# DIR/instances/<schema>/instances.json its instances, and
# DIR/encodings/<schema>/<lang>@<platform>.json what each language wrote, for
# another machine's --import. DIR/summary.md lists every schema.
# Exit status: 0 when every schema passes, 1 otherwise, 2 on a usage error.
set -uo pipefail

cd "$(dirname "$0")/.."
out=""
imports=()
langs=()
while (( $# )); do
    case "$1" in
        -o) out="${2:?-o needs a directory}"; shift 2 ;;
        --import) imports+=("${2:?--import needs a directory}"); shift 2 ;;
        -h|--help) sed -n '2,/^set -uo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
        -*) echo "unknown option $1" >&2; exit 2 ;;
        *) langs+=("$1"); shift ;;
    esac
done
out="${out:-target/interop-matrix/$(date +%Y%m%d-%H%M%S)-$$}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
python="${CDDLC_PYTHON:-python3}"
exe=""; [[ -f target/debug/cddlc.exe ]] && exe=.exe
cddlc="target/debug/cddlc$exe"
[[ -x "$cddlc" ]] || { echo "interop-matrix: no $cddlc (cargo build)" >&2; exit 2; }
lang_arg=()
if (( ${#langs[@]} )); then lang_arg=(--langs "$(IFS=,; echo "${langs[*]}")"); fi
plat_arg=()
[[ -n "${CDDLC_PLATFORM:-}" ]] && plat_arg=(--platform "$CDDLC_PLATFORM")
[[ -n "${CDDLC_MATRIX_DCBOR:-}" ]] && plat_arg+=(--dcbor)

summary="$out/summary.md"
{
    echo "# Interop matrix"
    echo
    echo "| schema | result |"
    echo "|---|---|"
} >"$summary"
failed=0
for schema in crates/backend-buildtest/schemas/*.cddl; do
    name="$(basename "$schema" .cddl)"
    if [[ -n "${CDDLC_INTEROP_SCHEMAS:-}" && ! ",$CDDLC_INTEROP_SCHEMAS," == *",$name,"* ]]; then
        continue
    fi
    if ! "$python" scripts/instances.py "$schema" --out "$out/instances/$name" \
            --seed "${CDDLC_MATRIX_SEED:-1}" --count "${CDDLC_MATRIX_COUNT:-10}" --cddlc "$cddlc" \
            >"$out/instances-$name.log" 2>&1; then
        echo "== $name: instances FAILED ($out/instances-$name.log)"
        echo "| $name | **instances failed** |" >>"$summary"
        failed=1
        continue
    fi
    # Another run's encodings of this schema: <dir>/encodings/<schema>/ or <dir>/<schema>/.
    imp=()
    for d in ${imports[@]+"${imports[@]}"}; do
        if [[ -d "$d/encodings/$name" ]]; then imp+=(--import "$d/encodings/$name")
        elif [[ -d "$d/$name" ]]; then imp+=(--import "$d/$name"); fi
    done
    "$python" scripts/interop-matrix.py "$out/instances/$name" ${lang_arg[@]+"${lang_arg[@]}"} \
        ${plat_arg[@]+"${plat_arg[@]}"} ${imp[@]+"${imp[@]}"} --cddlc "$cddlc" \
        --work "$out/$name" --export "$out/encodings/$name" >"$out/$name.log" 2>&1
    rc=$?
    line="$(grep -a '^interop matrix:' "$out/$name.log" | tail -1)"
    case $rc in
        0) echo "== $name: ok (${line#*: })"; echo "| $name | ok |" >>"$summary" ;;
        1) echo "== $name: FAILED (${line#*: })"; echo "| $name | **failures**: [$name/matrix.md]($name/matrix.md) |" >>"$summary"; failed=1 ;;
        *) echo "== $name: ERROR (exit $rc, $out/$name.log)"; tail -5 "$out/$name.log"
           echo "| $name | **error** (exit $rc): $name.log |" >>"$summary"; failed=1 ;;
    esac
done
echo "interop-matrix: $summary"
exit $failed
