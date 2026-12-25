#!/usr/bin/env bash
# Run one language's interop vectors for every reference schema: generate the
# library with its interop harness, put the harness where the library's tests
# live, and run them. The vectors are encoded by the Rust backend; each harness
# decodes them, checks the values, and re-encodes them byte for byte.
#
# Usage: scripts/interop.sh <lang> [cddlc binary]   (default: target/debug/cddlc)
#   lang: rust c cpp csharp nodejs python go java lua php swift
# Requires the language's toolchain, as its build tests do
# (crates/backend-buildtest); Python needs cbor2>=6.0 and pytest, Lua busted,
# PHP Composer (for PHPUnit).
# A missing toolchain is reported, with the command that installs it, and the
# language is skipped (it fails instead with CDDLC_REQUIRE_TOOLS set, as in
# CI). A schema whose build can't reach a package registry (rate limit,
# timeout) is retried, then reported as unavailable, not failed, unless
# CDDLC_REQUIRE_REGISTRIES is set (CI sets it on release PRs).
set -euo pipefail

lang="${1:?usage: scripts/interop.sh <lang> [cddlc binary]}"
cd "$(dirname "$0")/.."
default=target/debug/cddlc; [[ -f "$default.exe" ]] && default+=.exe   # Windows
cddlc="$(realpath "${2:-$default}")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Built with cddlc (cargo build), beside it: checks toolchains and reads logs.
toolchains="$(dirname "$cddlc")/cddlc-toolchains"
[[ "$cddlc" == *.exe ]] && toolchains+=.exe
if [[ -x "$toolchains" ]] && ! "$toolchains" --check "$lang"; then
    if [[ -n "${CDDLC_REQUIRE_TOOLS:-}" ]]; then
        echo "$lang interop: toolchain missing (CDDLC_REQUIRE_TOOLS is set)"
        exit 1
    fi
    echo "$lang interop: skipped, toolchain missing (install commands above)"
    exit 0
fi
retries="${CDDLC_NETWORK_RETRIES:-2}"

# Add the harness to a generated CMake project as a second test.
add_cmake_test() {
    local pkg="$1" src="$2"
    local lib
    lib="$(sed -nE 's/^target_link_libraries\(test_roundtrip ([^ )]+).*/\1/p' "$pkg/CMakeLists.txt")"
    cat >> "$pkg/CMakeLists.txt" <<EOF

add_executable(test_interop $src)
target_link_libraries(test_interop $lib)
add_test(NAME interop COMMAND test_interop)
EOF
}

busted_bin() {
    command -v busted 2>/dev/null || echo "$HOME/.luarocks/bin/busted"
}

run_one() {
    local name="$1" out="$2"
    local harness="$out/$name-interop/$lang"
    local pkg
    pkg="$(find "$out" -maxdepth 1 -type d -name "$name-cbor*" | head -1)"
    case "$lang" in
        rust)
            cp "$harness/interop_test.rs" "$pkg/tests/"
            # One short target directory for every schema: the crate's own
            # target/ put the test executables past link.exe's 260-character
            # path limit on Windows (dgtlrift/cddlc#215).
            (cd "$pkg" && CARGO_TARGET_DIR="$work/t" cargo test -q) ;;
        c)
            cp "$harness/test_interop.c" "$pkg/test/"
            add_cmake_test "$pkg" test/test_interop.c
            (cd "$pkg" && cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug \
                && cmake --build build --config Debug \
                && ctest --test-dir build -C Debug --output-on-failure) ;;
        cpp)
            cp "$harness/test_interop.cpp" "$pkg/test/"
            add_cmake_test "$pkg" test/test_interop.cpp
            (cd "$pkg" && cmake -S . -B build -DCMAKE_BUILD_TYPE=Debug \
                && cmake --build build --config Debug \
                && ctest --test-dir build -C Debug --output-on-failure) ;;
        csharp)
            cp "$harness/InteropTests.cs" "$pkg/tests/"
            (cd "$pkg" && dotnet test --nologo -v quiet) ;;
        nodejs)
            cp "$harness/interop.test.ts" "$pkg/tests/"
            (cd "$pkg" && npm install --no-audit --no-fund && npm run build && npm test) ;;
        python)
            cp "$harness/test_interop.py" "$pkg/tests/"
            (cd "$pkg" && PYTHONPATH=src "${CDDLC_PYTHON:-python3}" -m pytest -q tests) ;;
        go)
            cp "$harness/interop_test.go" "$pkg/"
            (cd "$pkg" && go mod tidy && go test ./...) ;;
        java)
            local package
            package="$(sed -nE 's/^package ([A-Za-z0-9_.]+);/\1/p' "$harness/InteropTest.java")"
            cp "$harness/InteropTest.java" "$pkg/src/test/java/${package//.//}/"
            (cd "$pkg" && mvn -B -ntp -q test) ;;
        lua)
            cp "$harness/interop_spec.lua" "$pkg/spec/"
            (cd "$pkg" && "$(busted_bin)" -o TAP) ;;
        php)
            cp "$harness/InteropTest.php" "$pkg/tests/"
            (cd "$pkg" && composer install --no-interaction --no-progress -q && php vendor/bin/phpunit) ;;
        swift)
            cp "$harness/InteropTests.swift" "$pkg"/Tests/*Tests/
            (cd "$pkg" && swift test) ;;
        *)
            echo "unknown language: $lang" >&2
            exit 2 ;;
    esac
}

failed=()
unavailable=()
for schema in crates/backend-buildtest/schemas/*.cddl; do
    name="$(basename "$schema" .cddl)"
    # CDDLC_INTEROP_SCHEMAS=records,tagged runs just those (file names, no .cddl).
    if [[ -n "${CDDLC_INTEROP_SCHEMAS:-}" && ! ",$CDDLC_INTEROP_SCHEMAS," == *",$name,"* ]]; then
        continue
    fi
    out="$work/$name"
    if ! "$cddlc" generate "$schema" -l "$lang" --interop --interop-langs "$lang" -o "$out" >/dev/null 2>"$work/generate.log"; then
        # A language whose backend doesn't hold the schema's shape yet says so
        # (dgtlrift/cddlc#136): not a failure.
        if grep -q "backend can't yet hold" "$work/generate.log"; then
            echo "== $lang $name: skipped ($(grep -o "dgtlrift/cddlc#[0-9]*" "$work/generate.log" | head -1))"
            continue
        fi
        cat "$work/generate.log" >&2
        failed+=("$name")
        continue
    fi
    attempt=0
    while true; do
        if run_one "$name" "$out" >"$work/run.log" 2>&1; then
            echo "== $lang $name: ok"
            break
        fi
        # A package registry that was unavailable isn't a failure of the code:
        # retry, then report it (as a GitHub Actions warning in CI).
        if [[ -x "$toolchains" ]] && reason="$("$toolchains" --registry-log "$work/run.log")"; then
            if (( attempt < retries )) && (( ${#unavailable[@]} == 0 )); then
                attempt=$((attempt + 1))
                echo "== $lang $name: registry unavailable ($reason); retrying in $((20 * attempt))s"
                sleep $((20 * attempt))
                rm -rf "$out"
                "$cddlc" generate "$schema" -l "$lang" --interop --interop-langs "$lang" -o "$out" >/dev/null 2>&1
                continue
            fi
            echo "== $lang $name: UNAVAILABLE ($reason)"
            unavailable+=("$name")
            break
        fi
        echo "== $lang $name: FAILED"
        cat "$work/run.log"
        failed+=("$name")
        break
    done
done

if (( ${#unavailable[@]} )); then
    msg="$lang interop: ${#unavailable[@]} schema(s) not run because a package registry was unavailable: ${unavailable[*]}"
    # A release (CDDLC_REQUIRE_REGISTRIES, set by CI on release PRs) must test
    # every schema; anywhere else an outage is only a warning.
    if [[ -n "${CDDLC_REQUIRE_REGISTRIES:-}" ]]; then
        echo "$msg"
        echo "CDDLC_REQUIRE_REGISTRIES is set (a release): every schema must run. Re-run when the registry is back."
        exit 1
    fi
    echo "WARNING: $msg"
    if [[ -n "${GITHUB_ACTIONS:-}" ]]; then
        echo "::warning title=Package registry unavailable::$msg"
    fi
fi
if (( ${#failed[@]} )); then
    echo "$lang interop failed: ${failed[*]}"
    exit 1
fi
if (( ${#unavailable[@]} )); then
    echo "$lang interop: the schemas that ran pass"
else
    echo "$lang interop: all schemas pass"
fi
