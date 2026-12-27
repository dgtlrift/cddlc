#!/usr/bin/env bash
# Installs, without root, the tools the PR checks install for themselves
# (.github/workflows/rust.yml), at CI's versions, so scripts/test-all.sh --ci
# runs every step as CI does:
#
#   typos 1.53.0              the spelling check (typos job, generated-format)
#   black 26.10.1             generated Python's formatting check
#   cbor2>=6.0, pytest        the Python build tests and interop
#   prettier 3.3.3            generated TypeScript's formatting check
#
# They go in DIR (default: target/ci-tools), with DIR/env.sh setting PATH,
# PYTHON, CDDLC_PYTHON and PRETTIER for them; scripts/test-all.sh sources it
# when it's there. Then it lists the toolchains a run here still lacks, which
# need root or a large download (Swift, Lua's busted, versitygw, the s390x
# cross toolchain), and how CI gets each.
#
# Usage: scripts/ci-tools.sh [DIR]
set -euo pipefail

cd "$(dirname "$0")/.."
dir="${1:-target/ci-tools}"
mkdir -p "$dir/bin"
dir="$(cd "$dir" && pwd)"

TYPOS=1.53.0
BLACK=26.10.1
PRETTIER=3.3.3

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64)  typos_asset="x86_64-unknown-linux-musl.tar.gz" ;;
    Linux-aarch64) typos_asset="aarch64-unknown-linux-musl.tar.gz" ;;
    Darwin-arm64)  typos_asset="aarch64-apple-darwin.tar.gz" ;;
    Darwin-x86_64) typos_asset="x86_64-apple-darwin.tar.gz" ;;
    *) typos_asset="" ;;
esac
if [[ "$("$dir/bin/typos" --version 2>/dev/null)" != "typos-cli $TYPOS" ]]; then
    if [[ -n "$typos_asset" ]]; then
        echo "ci-tools: typos $TYPOS"
        curl -fsSL "https://github.com/crate-ci/typos/releases/download/v$TYPOS/typos-v$TYPOS-$typos_asset" \
            | tar -xz -C "$dir/bin" ./typos
    else
        echo "ci-tools: no typos release for $(uname -sm): cargo install typos-cli --version $TYPOS"
    fi
fi

py="${CDDLC_PYTHON:-python3}"
if [[ ! -x "$dir/venv/bin/python" ]]; then
    echo "ci-tools: a Python venv ($("$py" -V))"
    "$py" -m venv "$dir/venv"
fi
echo "ci-tools: black $BLACK, cbor2, pytest"
"$dir/venv/bin/python" -m pip install -q --disable-pip-version-check "black==$BLACK" 'cbor2>=6.0' pytest

if [[ "$("$dir/prettier/node_modules/.bin/prettier" --version 2>/dev/null)" != "$PRETTIER" ]]; then
    echo "ci-tools: prettier $PRETTIER"
    npm install -s --no-fund --no-audit --prefix "$dir/prettier" "prettier@$PRETTIER" >/dev/null
fi

# busted, from `luarocks --local install busted`, is in ~/.luarocks/bin.
path="$dir/bin:$dir/venv/bin"
[[ -d "$HOME/.luarocks/bin" ]] && path+=":$HOME/.luarocks/bin"
cat >"$dir/env.sh" <<EOF
# Written by scripts/ci-tools.sh: the PR checks' tools, at their versions.
export PATH="$path:\$PATH"
export PYTHON="$dir/venv/bin/python"
export CDDLC_PYTHON="$dir/venv/bin/python"
export PRETTIER="$dir/prettier/node_modules/.bin/prettier"
EOF
echo "ci-tools: $dir/env.sh (scripts/test-all.sh reads it)"

# What's still missing, and how CI has it.
# shellcheck disable=SC1091
. "$dir/env.sh"
missing=()
need() { command -v "$1" >/dev/null 2>&1 || missing+=("$1: $2"); }
need cargo    "https://rustup.rs"
need cmake    "the C and C++ build tests: apt install cmake build-essential"
need dotnet   "C#: https://dot.net (CI: actions/setup-dotnet)"
need node     "Node.js 22 (CI: actions/setup-node)"
need go       "Go (CI: actions/setup-go)"
need mvn      "Java 21 and Maven (CI: actions/setup-java)"
need lua5.4   "apt install lua5.4 liblua5.4-dev luarocks"
need busted   "luarocks --lua-version 5.4 --local install busted"
need dart     "https://dart.dev/get-dart (CI: dart-lang/setup-dart)"
need php      "PHP and Composer (CI: shivammathur/setup-php)"
need composer "https://getcomposer.org"
need swift    "https://www.swift.org/install (the ubuntu runner has it)"
need gofmt    "comes with Go"
need versitygw "the CoAP → S3 step: versitygw 1.12.0's .deb (rust.yml)"
if (( ${#missing[@]} )); then
    echo
    echo "ci-tools: still missing here; their steps fail under test-all.sh --ci:"
    printf '  %s\n' "${missing[@]}"
fi
