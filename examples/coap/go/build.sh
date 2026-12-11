#!/usr/bin/env bash
# Builds the Go CoAP reference application: build/coap-device, one static
# binary with the fixtures in it.
#
#   build/generated/   what cddlc generates from ../schema/coap-device.cddl
#                      (go.mod points coap-device-cbor there)
#   fixtures/          the contract's fixtures, which the binary embeds
#
#   CDDLC            the cddlc to run (default: cddlc on PATH)
#   GOOS, GOARCH     build for another platform (go env), as run.sh does
#                    for a remote host
#   OUT              the binary (default build/coap-device)
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cddlc="${CDDLC:-cddlc}"
cd "$here"

rm -rf build/generated fixtures
mkdir -p build/generated fixtures

# 1. The types and codec, from the shared schema.
if ! "$cddlc" generate ../schema/coap-device.cddl --lang go --output build/generated >/dev/null 2>&1; then
    "$cddlc" generate ../schema/coap-device.cddl --lang go --output build/generated
    exit 1
fi

# 2. The fixtures, embedded in the binary.
cp ../schema/fixtures/*.cbor fixtures/

# 3. The binary. CGO_ENABLED=0: static, so it runs on any machine of its
#    platform with nothing installed.
CGO_ENABLED=0 go build -trimpath -o "${OUT:-build/coap-device}" .
