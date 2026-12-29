#!/usr/bin/env bash
# Builds the C++ CoAP reference application: build/coap-device.
#
#   build/generated/   what cddlc generates from ../schema/coap-device.cddl
#                      (--lang cpp --alloc heap: std::vector for arrays, so a
#                      pack has as many records as it's sent)
#   build/libcoap/     libcoap, built here with OpenSSL, when pkg-config
#                      doesn't find libcoap-3-openssl (apt: libcoap3-dev;
#                      brew: libcoap) and the C app hasn't built the same one
#                      in ../c/build/libcoap. Pinned to LIBCOAP_VERSION.
#
# Needs a C++17 compiler, CMake, pkg-config and OpenSSL's headers (apt:
# build-essential cmake pkg-config libssl-dev). The generated code fetches
# NanoCBOR with CMake.
#
#   ./build.sh       everything
#   ./build.sh app   without running cddlc: build/generated is already there
#                    (what ../run.sh does on a remote host, which has no cddlc)
#
#   CDDLC   the cddlc to run (default: cddlc on PATH)
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cddlc="${CDDLC:-cddlc}"
# The same libcoap as the C app (../c/build.sh), built the same way: with its
# assertions on (obgm/libcoap#2323).
LIBCOAP_VERSION=4.3.5b
LIBCOAP_BUILD="$LIBCOAP_VERSION-asserts"   # the .done marker: change it to rebuild
cd "$here"

if [[ "${1:-}" != app ]]; then
    rm -rf build/generated
    mkdir -p build/generated
    if ! "$cddlc" generate ../schema/coap-device.cddl --lang cpp --alloc heap --output build/generated >/dev/null 2>&1; then
        "$cddlc" generate ../schema/coap-device.cddl --lang cpp --alloc heap --output build/generated
        exit 1
    fi
fi

prefix_path=()
if ! pkg-config --exists libcoap-3-openssl 2>/dev/null; then
    prefix="$here/build/libcoap"
    if [[ -f "$here/../c/build/libcoap/.done-$LIBCOAP_BUILD" ]]; then
        prefix="$(cd "$here/../c/build/libcoap" && pwd)"
    elif [[ ! -f "$prefix/.done-$LIBCOAP_BUILD" ]]; then
        echo "build.sh: building libcoap $LIBCOAP_VERSION with OpenSSL into build/libcoap" >&2
        src="$here/build/libcoap-src"
        rm -rf "$src" "$prefix"
        mkdir -p "$src"
        curl -fsSL "https://github.com/obgm/libcoap/archive/refs/tags/v$LIBCOAP_VERSION.tar.gz" \
            | tar -xz -C "$src" --strip-components=1
        cmake -S "$src" -B "$src/build" -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_BUILD_TYPE=Release \
            -DCMAKE_C_FLAGS_RELEASE="-O2" \
            -DENABLE_DTLS=ON -DDTLS_BACKEND=openssl -DENABLE_TCP=ON -DBUILD_SHARED_LIBS=OFF \
            -DENABLE_DOCS=OFF -DENABLE_EXAMPLES=OFF -DENABLE_TESTS=OFF >/dev/null
        cmake --build "$src/build" -j "$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)" >/dev/null
        cmake --install "$src/build" >/dev/null
        rm -rf "$src"
        touch "$prefix/.done-$LIBCOAP_BUILD"
    fi
    prefix_path=(-DCMAKE_PREFIX_PATH="$prefix")
fi

cmake -S . -B build/cmake -DCMAKE_BUILD_TYPE=Release "${prefix_path[@]}" >/dev/null
cmake --build build/cmake -j "$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)" >/dev/null
cp build/cmake/coap-device build/coap-device
