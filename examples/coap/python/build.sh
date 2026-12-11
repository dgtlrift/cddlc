#!/usr/bin/env bash
# Builds the Python CoAP reference application into build/:
#
#   build/generated/   what cddlc generates from ../schema/coap-device.cddl
#   build/lib/         aiocoap and cbor2, from requirements.txt
#   build/fixtures/    the contract's fixtures
#
# Then ./coap-device runs it.
#
#   ./build.sh         all three
#   ./build.sh libs    only build/lib: what another machine needs after it's
#                      been sent the rest of build/ (cbor2 is compiled code, so
#                      build/lib is for this machine's platform)
#
#   CDDLC   the cddlc to run (default: cddlc on PATH)
#   PYTHON  the Python 3.11 or later whose pip installs the libraries (default: python3)
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cddlc="${CDDLC:-cddlc}"
python="${PYTHON:-python3}"
out="$here/build"

# The libraries, beside the app, once per requirements.txt.
libs() {
    if [[ ! -f "$out/lib/.done" ]] || ! cmp -s "$here/requirements.txt" "$out/lib/.done"; then
        rm -rf "$out/lib"
        "$python" -m pip install --quiet --disable-pip-version-check \
            --target "$out/lib" -r "$here/requirements.txt"
        cp "$here/requirements.txt" "$out/lib/.done"
    fi
}

if [[ "${1:-}" == libs ]]; then
    libs
    exit
fi

rm -rf "$out/generated" "$out/fixtures"
mkdir -p "$out/generated" "$out/fixtures"

# 1. The types and codec, from the shared schema.
if ! "$cddlc" generate "$here/../schema/coap-device.cddl" --lang python --output "$out/generated" >/dev/null 2>&1; then
    "$cddlc" generate "$here/../schema/coap-device.cddl" --lang python --output "$out/generated"
    exit 1
fi

# 2. aiocoap and cbor2.
libs

# 3. The fixtures, so the app needs nothing outside its own directory.
cp "$here"/../schema/fixtures/*.cbor "$out/fixtures/"
