#!/usr/bin/env bash
# Run the workspace tests, every language's build tests and interop, with the
# languages in parallel.
#
# Usage: scripts/test-all.sh [-j N] [-o DIR] [--ci] [--skip GROUP/STEP] [--no-interop] [--list] [lang ...]
#   -j N          groups run at once (default: half the CPUs, at least 1)
#   -o DIR        where this run's logs go (default: target/test-all/<time>-<pid>)
#   --ci          as the PR's checks do: a missing toolchain or tool fails its
#                 step instead of being skipped (CDDLC_REQUIRE_TOOLS=1)
#   --skip G/S    leave out a step this machine can't run (java/coap-s3): it's
#                 listed in the summary as skipped, never as passed; repeatable
#   --no-interop  build tests only
#   --list        print each group's steps, and run nothing
#   lang ...      only these groups: rust nodejs java dart cpp csharp c
#                 workspace package format python go lua php swift big-endian
#                 schema-fuzz (default: all, longest first; big-endian and
#                 schema-fuzz only when named, schema-fuzz also when
#                 CDDLC_EXTERNAL_SCHEMAS is set)
#
# The steps are the PR checks' Linux steps (.github/workflows/rust.yml and
# platforms.yml), so a run that passes here with --ci passes there:
#   workspace  rustfmt's check, typos, no CRLF line ends, `cargo test --workspace`, the library
#              with only some backends, the scripts' unit tests, the snapshot
#   package    every crate packaged, and a build.rs that uses cddlc
#   format     the generated code's formatting (scripts/check-generated-format.sh;
#              black, prettier and typos: $PYTHON, $PRETTIER)
#   <lang>     its build tests in every format (dCBOR too), the corpus build
#              tests, interop; java also the CoAP reference applications, their
#              load test and the S3 pipeline (versitygw)
#   big-endian big-endian.yml: C and C++ cross-compiled for s390x and run under
#              QEMU, and cddlc's snapshot on s390x against x86_64's. CI runs it
#              only on PRs that touch the C/C++ backends or what they use, and
#              it isn't required. It needs gcc-s390x-linux-gnu,
#              g++-s390x-linux-gnu, qemu-user (apt, root) and the Rust target
#              s390x-unknown-linux-gnu (rustup).
# scripts/tests/test_ci_parity.py checks that the list stays the workflows'.
# scripts/ci-tools.sh installs the tools CI installs (typos, black, cbor2,
# pytest, prettier, at CI's versions) in target/ci-tools, whose env.sh this
# reads when it's there.
# What only macOS and Windows runners do (platforms.yml) needs those machines:
# CDDLC_TEST_PLATFORMS, below.
#
# Each group runs its steps in order; groups run in parallel. Nothing two
# groups write is shared:
#   - each group has its own directory under the run's, with a log per step
#     and a `status` file (step, exit code, seconds);
#   - each group has its own TMPDIR, outside the repository (a Rust crate
#     generated under it would be taken for part of the cddlc workspace), so
#     the build tests' and interop's work directories and the tools'
#     temporary files stay apart; it's removed when the run ends;
#   - each run has its own directory, so runs don't overwrite each other;
#   - the Rust workspace is built once, before the groups start, and the build
#     tests run from that test binary, so no two `cargo` processes share its
#     target directory;
#   - the Java group runs its Maven builds one at a time, as `mvn` doesn't
#     share `~/.m2` safely. npm, pub, NuGet, Go and Cargo lock their caches.
#
# By default everything runs on this machine (localhost). Other machines are
# used only when CDDLC_TEST_HOSTS or CDDLC_TEST_PLATFORMS is set:
#
#   CDDLC_TEST_HOSTS       hosts to share the groups with, as user@hostname,
#                          separated by spaces or commas: each group runs once,
#                          somewhere. Unset or empty: this machine only.
#   CDDLC_TEST_PLATFORMS   hosts that each run every selected group as well
#                          (dgtlrift/cddlc#216), the same form: the same steps on
#                          every platform, side by side. With CDDLC_TEST_HOSTS
#                          too, those share this machine's part, and each
#                          platform host runs its full set. A host in both is
#                          a platform host only.
#   CDDLC_TEST_REMOTE_DIR  where each host keeps its checkout (default
#                          ~/cddlc-dist-build, on the host): <dir>/<branch>/repo,
#                          and each run's logs in <dir>/<branch>/out/<run>.
#   CDDLC_TEST_REMOTE_ENV  variables for the host's run, e.g.
#                          "CDDLC_PYTHON=/home/me/venv/bin/python".
#
# ssh must log in to each host without a password or passphrase prompt (a key
# in the host's ~/.ssh/authorized_keys, loaded in ssh-agent if it has a
# passphrase): it runs with BatchMode, so `ssh -o BatchMode=yes user@host true`
# must succeed. A host that doesn't is skipped, and its groups run here.
# To keep keys the same on every machine, chezmoi (https://www.chezmoi.io)
# syncs dotfiles: public keys as they are, private keys encrypted
# (`chezmoi add --encrypt ~/.ssh/id_ed25519`, with age or gpg).
#
# The groups are shared between this machine and the hosts, longest first, to
# whichever has the least work so far. Each host's checkout is cloned from
# `origin` once, checked out at this branch's pushed commit (its upstream, or
# its merge base with origin/main), and overwritten with every file that
# differs here (committed, uncommitted or untracked; files deleted here are
# deleted there). Its `target/` is kept, so builds stay warm. The host runs
# its share with its own scripts/test-all.sh, and its logs are copied back
# here, under the same layout; summary.txt says where each step ran. A host
# that can't be reached or synced has its groups run here instead. A host
# needs git, read access to `origin`, and the toolchains of its groups.
# CDDLC_REQUIRE_TOOLS, CDDLC_REQUIRE_REGISTRIES and CDDLC_NETWORK_RETRIES are
# passed on.
#
# A platform host syncs and runs the same way, and its logs go to
# <run>/platforms/<host>/. It has no fallback, since the point is that
# platform: one that can't be reached, synced or finish a group is reported
# in the summary, and counts as a failure. Every run, here and on each host,
# records the platform in <run>/platform.txt: OS and version, CPU
# architecture, and the toolchain versions it used. The summary then has a
# matrix of each step against each platform (linux-x86_64, macos-arm64,
# windows-x86_64, ...), and lists each failure with its platform's log.
# With the workspace group, it also compares each platform's snapshot (every
# file cddlc generates, and the interop vectors' bytes; scripts/snapshot.sh,
# dgtlrift/cddlc#217) with this machine's: a file that differs is a failure,
# and the summary names it. schema-fuzz runs here only.
#
# schema-fuzz (dgtlrift/cddlc#281) runs scripts/schema-fuzz.py on each schema
# in CDDLC_EXTERNAL_SCHEMAS (paths separated by `:`; a schema kept outside
# the repository stays there), with CDDLC_FUZZ_SEED (default: a random one,
# in the log) and CDDLC_FUZZ_COUNT values per type (default 30), in C++, C#,
# Python, PHP, Go and Java. Each schema's report is copied to the run's logs
# (schema-fuzz/fuzz-<name>.report.md and .json). It always runs on this
# machine, where the schemas are. Asked for by name without the variable, it
# fuzzes one build-test schema, as a check of the pipeline itself. Either way
# it first runs the scripts' own unit tests (scripts/tests).
#
# Toolchains a group needs and lacks are reported and skipped, as the build
# tests and interop do (CDDLC_REQUIRE_TOOLS makes them fail). Python uses
# CDDLC_PYTHON if set.
# Runs under bash 3.2 (macOS's /bin/bash) and later, with GNU or BSD tools,
# and under Git for Windows's bash (dgtlrift/cddlc#215; CI: platforms.yml).
# Exit status: 0 when every step passed (on every platform), 1 otherwise.
set -uo pipefail

cd "$(dirname "$0")/.."
root="$(pwd)"
# The PR checks' tools, from scripts/ci-tools.sh.
# shellcheck disable=SC1091
[[ -f "$root/target/ci-tools/env.sh" ]] && . "$root/target/ci-tools/env.sh"

# nproc is GNU; macOS and the BSDs have sysctl.
cpus="$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 2)"
jobs=$(( cpus / 2 ))
(( jobs < 1 )) && jobs=1
out=""
interop=1
list=0
skip_steps=" "
want=()
while (( $# )); do
    case "$1" in
        -j) jobs="${2:?-j needs a number}"; shift 2 ;;
        -o) out="${2:?-o needs a directory}"; shift 2 ;;
        --no-interop) interop=0; shift ;;
        --ci) export CDDLC_REQUIRE_TOOLS=1; shift ;;
        --list) list=1; shift ;;
        --skip) skip_steps+="${2:?--skip needs GROUP/STEP} "; shift 2 ;;
        -h|--help) sed -n '2,/^set -uo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
        -*) echo "unknown option $1" >&2; exit 2 ;;
        *) want+=("$1"); shift ;;
    esac
done

# Longest first, so the long groups don't start last (a full run on 8 CPUs:
# Rust ~20 min of steps, Node ~17, Java ~16, Dart ~11, C++ ~8, C# ~8).
all=(rust nodejs java dart cpp csharp c workspace python go lua php swift package format)
# Fuzzing external schemas: part of a full run only when there are some.
[[ -n "${CDDLC_EXTERNAL_SCHEMAS:-}" ]] && all+=(schema-fuzz)
(( ${#want[@]} )) || want=("${all[@]}")
for g in "${want[@]}"; do
    [[ " ${all[*]} big-endian schema-fuzz " == *" $g "* ]] || { echo "unknown group $g (one of: ${all[*]} big-endian schema-fuzz)" >&2; exit 2; }
done

# --list: the steps, as the groups below run them, and nothing else.
if (( list )); then
    eval "$(sed -n '/^steps_of() {/,/^}/p' "$0")"
    for g in "${want[@]}"; do
        while read -r kind arg; do echo "$g $kind${arg:+ $arg}"; done < <(steps_of "$g")
    done
    exit 0
fi

out="${out:-$root/target/test-all/$(date +%Y%m%d-%H%M%S)-$$}"
mkdir -p "$out"
out="$(realpath "$out")"
scratch="$(mktemp -d "${TMPDIR:-/tmp}/cddlc-test-all-XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

# ── This platform (dgtlrift/cddlc#216) ────────────────────────────────────────

# <os>-<arch>: linux-x86_64, macos-arm64, windows-x86_64, ...
platform_label() {
    local os arch
    case "$(uname -s)" in
        Linux) os=linux ;; Darwin) os=macos ;;
        MINGW*|MSYS*|CYGWIN*) os=windows ;;
        *) os="$(uname -s | tr '[:upper:]' '[:lower:]')" ;;
    esac
    case "$(uname -m)" in
        arm64|aarch64) arch=arm64 ;; x86_64|amd64) arch=x86_64 ;;
        *) arch="$(uname -m)" ;;
    esac
    echo "$os-$arch"
}
# A tool's version, its first line, or "not installed".
tool_version() {
    local name="$1"; shift
    local v="not installed"
    command -v "$1" >/dev/null 2>&1 && v="$("$@" 2>&1 </dev/null | tr -d '\r' | sed '/^[[:space:]]*$/d' | head -1)"
    printf '%-9s %s\n' "$name:" "$v"
}
describe_platform() {
    echo "platform: $(platform_label)"
    echo "host:     $(uname -n)"
    case "$(uname -s)" in
        Darwin) echo "os:       macOS $(sw_vers -productVersion 2>/dev/null) (Darwin $(uname -r))" ;;
        Linux)  echo "os:       $( . /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-Linux}") ($(uname -r))" ;;
        MINGW*|MSYS*|CYGWIN*)
                echo "os:       $(cmd.exe //c ver 2>/dev/null | tr -d '\r' | sed '/^[[:space:]]*$/d' | head -1) ($(uname -s))" ;;
        *)      echo "os:       $(uname -sr)" ;;
    esac
    echo "arch:     $(uname -m)"
    echo "cpus:     $cpus"
    echo "bash:     $BASH_VERSION"
    tool_version rustc  rustc -V
    tool_version cargo  cargo -V
    tool_version cc     cc --version
    tool_version c++    c++ --version
    tool_version cl     cl
    tool_version cmake  cmake --version
    tool_version dotnet dotnet --version
    tool_version go     go version
    tool_version node   node -v
    tool_version java   java -version
    tool_version python "${CDDLC_PYTHON:-python3}" -V
    tool_version lua    lua -v
    tool_version php    php -v
    tool_version swift  swift --version
    tool_version dart   dart --version
}
describe_platform >"$out/platform.txt"
platform_label >"$out/platform"

# Unset or empty CDDLC_TEST_HOSTS and CDDLC_TEST_PLATFORMS: this machine only.
# A host in both is a platform host only: one run at a time holds its checkout.
platforms=()
read -r -a platforms <<<"$(echo "${CDDLC_TEST_PLATFORMS:-}" | tr ',' ' ')"
hosts=()
for h in $(echo "${CDDLC_TEST_HOSTS:-}" | tr ',' ' '); do
    if [[ " ${platforms[*]+${platforms[*]}} " == *" $h "* ]]; then
        echo "test-all: $h is in CDDLC_TEST_PLATFORMS too: a platform host only"
    else
        hosts+=("$h")
    fi
done
plan="$jobs at once here"
(( ${#hosts[@]} )) && plan+="; hosts: ${hosts[*]}"
(( ${#platforms[@]} )) && plan+="; platforms: ${platforms[*]}"
(( ${#hosts[@]} + ${#platforms[@]} )) || plan="$jobs at once, this machine only"
echo "test-all: $out (${#want[@]} groups, $plan)"

# ── Build once ────────────────────────────────────────────────────────────────

prep="$out/prep.log"
echo "test-all: building ..."
if ! { cargo build -q --bins \
        && cargo test -q --workspace --no-run \
        && cargo test -q -p backend-buildtest --test build_validation --no-run \
        && cargo test -q -p backend-buildtest --test corpus_build --no-run; } >"$prep" 2>&1; then
    echo "test-all: build failed, see $prep"
    tail -20 "$prep"
    exit 1
fi
# The build tests' binary, run directly so the groups don't take Cargo's lock.
buildtests="$(cargo test -q -p backend-buildtest --test build_validation --no-run --message-format=json 2>/dev/null \
    | grep -o '"executable":"[^"]*build_validation[^"]*"' | tail -1 | sed 's/.*"executable":"//; s/"$//; s/\\\\/\\/g')"
if [[ ! -x "$buildtests" ]]; then
    echo "test-all: can't find the build_validation test binary" | tee -a "$prep"
    exit 1
fi
# The corpus build tests' (dgtlrift/cddlc#143), the same way.
corpustests="$(cargo test -q -p backend-buildtest --test corpus_build --no-run --message-format=json 2>/dev/null \
    | grep -o '"executable":"[^"]*corpus_build[^"]*"' | tail -1 | sed 's/.*"executable":"//; s/"$//; s/\\\\/\\/g')"
if [[ ! -x "$corpustests" ]]; then
    echo "test-all: can't find the corpus_build test binary" | tee -a "$prep"
    exit 1
fi
# Windows (Git for Windows's bash) names it cddlc.exe (dgtlrift/cddlc#215).
exe=""; [[ -f "$root/target/debug/cddlc.exe" ]] && exe=.exe
cddlc="$root/target/debug/cddlc$exe"

# ── Groups ────────────────────────────────────────────────────────────────────

# The steps of a group: `build <test>`, `interop <lang>`, `fmt` (rustfmt's
# check: cddlc's sources are formatted; dgtlrift/cddlc#231), `typos` (the
# spelling check, when typos is installed; dgtlrift/cddlc#334), `workspace`,
# or `snapshot` (scripts/snapshot.sh: every file cddlc generates, hashed, for
# comparing platforms; dgtlrift/cddlc#217).
steps_of() {
    local i=$interop
    case "$1" in
        workspace) echo "fmt"; echo "typos"; echo "eol"; echo "workspace"; echo "features"; echo "scripts"; echo "snapshot" ;;
        package) echo "package"; echo "build-rs" ;;
        format)  echo "format" ;;
        rust)    echo "build rust"; echo "build rust_no_std"; echo "build rust_json"; echo "build rust_dcbor"
                 echo "corpus rust"; (( i )) && echo "interop rust" ;;
        c)       echo "build c"; echo "build c_json"; echo "build c_dcbor"; echo "corpus c"; (( i )) && echo "interop c" ;;
        cpp)     echo "build cpp"; echo "build cpp_json"; echo "build cpp_dcbor"; echo "corpus cpp"; (( i )) && echo "interop cpp" ;;
        csharp)  echo "build csharp"; echo "build csharp_json"; echo "build csharp_dcbor"; echo "corpus csharp"
                 (( i )) && echo "interop csharp" ;;
        python)  echo "build python"; echo "build python_json"; echo "build python_dcbor"; echo "corpus python"
                 (( i )) && echo "interop python" ;;
        go)      echo "build go"; echo "build go_json"; echo "build go_dcbor"; echo "corpus go"; (( i )) && echo "interop go" ;;
        java)    echo "build java"; echo "build java_json"; echo "build java_ee"; echo "build java_ee_json"; echo "build java_dcbor"
                 echo "corpus java"; (( i )) && echo "interop java"
                 (( i )) && { echo "coap loopback,local"; echo "coap load"; echo "coap s3"; } ;;
        nodejs)  echo "build nodejs"; echo "build zod"; echo "build nodejs_dcbor"; echo "corpus nodejs"; echo "corpus zod"
                 (( i )) && echo "interop nodejs" ;;
        lua)     echo "build lua"; echo "build lua_json"; echo "build lua_dcbor"; echo "corpus lua"; (( i )) && echo "interop lua" ;;
        php)     echo "build php"; echo "build php_json"; echo "build php_dcbor"; echo "corpus php"; (( i )) && echo "interop php" ;;
        swift)   echo "build swift"; echo "build swift_json"; echo "build swift_dcbor"; echo "corpus swift"; (( i )) && echo "interop swift" ;;
        big-endian)
                 echo "byte-order"
                 for t in c c_json c_dcbor cpp cpp_json cpp_dcbor; do echo "be-build $t"; done
                 (( i )) && { echo "be-interop c"; echo "be-interop cpp"; }
                 echo "be-snapshot" ;;
        dart)    echo "build dart"; echo "build dart_json"; echo "build dart_dcbor"; echo "corpus dart" ;;
        schema-fuzz)
            echo "scripts"
            if [[ -n "${CDDLC_EXTERNAL_SCHEMAS:-}" ]]; then
                tr ':' '\n' <<<"$CDDLC_EXTERNAL_SCHEMAS" | sed '/^$/d; s/^/fuzz /'
            else
                echo "fuzz $root/crates/backend-buildtest/schemas/choices.cddl"
            fi ;;
    esac
    return 0
}

# A step's name, and its log's: `build rust` is build-rust.
step_name() {
    if [[ "$1" == fuzz ]]; then echo "fuzz-$(basename "$2" .cddl)"; else echo "${1}${2:+-${2//,/-}}"; fi
}

# Whether the s390x cross toolchain and QEMU are here (and, for be-snapshot,
# the Rust target): if not, says what's missing.
be_tools() {
    local t
    for t in s390x-linux-gnu-gcc s390x-linux-gnu-g++ qemu-s390x; do
        command -v "$t" >/dev/null 2>&1 || {
            echo "big-endian: skipped, $t not installed (apt install gcc-s390x-linux-gnu g++-s390x-linux-gnu qemu-user)"
            return 1; }
    done
    if [[ "$1" == be-snapshot ]] && ! rustup target list --installed 2>/dev/null | grep -qx s390x-unknown-linux-gnu; then
        echo "big-endian: skipped, no Rust target s390x-unknown-linux-gnu (rustup target add s390x-unknown-linux-gnu)"
        return 1
    fi
    return 0
}

# Runs one group's steps in order, in its own directory and TMPDIR.
run_group() {
    local g="$1" dir="$out/$1" tmp="$scratch/$1"
    mkdir -p "$dir" "$tmp"
    : >"$dir/status"
    local kind arg name log start rc
    while read -r kind arg; do
        name="$(step_name "$kind" "$arg")"
        log="$dir/$name.log"
        start=$(date +%s)
        if [[ "$skip_steps" == *" $g/$name "* ]]; then
            echo "$g/$name: skipped (--skip)" >"$log"
            echo "$name 0 0 skipped" >>"$dir/status"
            printf 'test-all: %-8s %-22s %s\n' "$g" "$name" "skipped (--skip)"
            continue
        fi
        # A step reads nothing: stdin is this loop's list of steps (run.sh would take it).
        { case "$kind" in
            fmt)       cargo fmt --all --check >"$log" 2>&1 ;;
            # Reported, not failed, without typos, as a missing toolchain is.
            typos)     if command -v typos >/dev/null 2>&1; then typos >"$log" 2>&1
                       else echo "typos: skipped, not installed (cargo install typos-cli)" >"$log"
                           [[ -z "${CDDLC_REQUIRE_TOOLS:-}" ]]; fi ;;
            workspace) TMPDIR="$tmp" cargo test -q --workspace --no-fail-fast >"$log" 2>&1 ;;
            # No file checked in with CRLF line ends (platforms.yml).
            eol)       git ls-files --eol | awk '$2 == "w/crlf" { print; bad = 1 } END { exit bad }' >"$log" 2>&1 ;;
            # One Cargo feature per backend (dgtlrift/cddlc#333).
            features)  { cargo check -q -p cddlc --lib --no-default-features \
                           && cargo test -q -p cddlc --no-default-features --features rust --test features; } >"$log" 2>&1 ;;
            # Every crate can be published (dgtlrift/cddlc#111).
            package)   cargo package -q --workspace --exclude backend-buildtest >"$log" 2>&1 ;;
            build-rs)  TMPDIR="$tmp" cargo test -q -p cddlc --test library build_rs_end_to_end -- --ignored >"$log" 2>&1 ;;
            format)    if ! { command -v typos && command -v gofmt && "${PYTHON:-python3}" -m black --version \
                                && "${PRETTIER:-prettier}" --version; } >"$log" 2>&1; then
                           echo "format: skipped, needs gofmt, typos, black (\$PYTHON -m black) and prettier (\$PRETTIER)" >>"$log"
                           [[ -n "${CDDLC_REQUIRE_TOOLS:-}" ]] && false
                       else TMPDIR="$tmp" PRETTIER="${PRETTIER:-prettier}" PYTHON="${PYTHON:-python3}" \
                           scripts/check-generated-format.sh >>"$log" 2>&1; fi ;;
            # The list, and the files packed (~10 MB), in the run's logs.
            snapshot)  { scripts/snapshot.sh -c "$cddlc" "$tmp/snapshot" \
                           && mkdir -p "$dir/snapshot" \
                           && cp "$tmp/snapshot/manifest.txt" "$tmp/snapshot/tree.tar.gz" "$dir/snapshot/"; } >"$log" 2>&1 ;;
            # The scripts' own unit tests (scripts/tests).
            scripts)   "${CDDLC_PYTHON:-python3}" -m unittest discover -s scripts/tests >"$log" 2>&1 ;;
            build)     (cd crates/backend-buildtest && TMPDIR="$tmp" "$buildtests" --ignored --exact "test_build_$arg") >"$log" 2>&1 ;;
            # big-endian.yml: s390x under QEMU (dgtlrift/cddlc#496). Without the
            # cross toolchain, skipped, or failed under CDDLC_REQUIRE_TOOLS.
            byte-order|be-build|be-interop|be-snapshot)
                       if ! be_tools "$kind" >"$log"; then
                           [[ -z "${CDDLC_REQUIRE_TOOLS:-}" ]]
                       else case "$kind" in
                           byte-order) s390x-linux-gnu-gcc -O2 -o "$tmp/byte-order" ci/byte-order.c \
                                           && qemu-s390x -L /usr/s390x-linux-gnu "$tmp/byte-order" ;;
                           be-build)   (cd crates/backend-buildtest && TMPDIR="$tmp" \
                                           CMAKE_TOOLCHAIN_FILE="$root/ci/s390x-linux-gnu.cmake" \
                                           "$buildtests" --ignored --exact "test_build_$arg") ;;
                           be-interop) TMPDIR="$tmp" CMAKE_TOOLCHAIN_FILE="$root/ci/s390x-linux-gnu.cmake" \
                                           scripts/interop.sh "$arg" "$cddlc" ;;
                           be-snapshot) CARGO_TARGET_S390X_UNKNOWN_LINUX_GNU_LINKER=s390x-linux-gnu-gcc \
                                           cargo build -q --bin cddlc --target s390x-unknown-linux-gnu \
                                        && printf '#!/bin/sh\nexec qemu-s390x -L /usr/s390x-linux-gnu "%s" "$@"\n' \
                                           "$root/target/s390x-unknown-linux-gnu/debug/cddlc" >"$tmp/cddlc-s390x" \
                                        && chmod +x "$tmp/cddlc-s390x" \
                                        && scripts/snapshot.sh -c "$cddlc" "$tmp/snapshot-x86_64" \
                                        && scripts/snapshot.sh -c "$tmp/cddlc-s390x" "$tmp/snapshot-s390x" \
                                        && scripts/snapshot.sh --compare "$tmp/snapshot-x86_64" "$tmp/snapshot-s390x" ;;
                       esac >>"$log" 2>&1; fi ;;
            corpus)    (cd crates/backend-buildtest && TMPDIR="$tmp" "$corpustests" --ignored --exact "corpus_$arg") >"$log" 2>&1 ;;
            # The CoAP reference applications (examples/coap/README.md), as the Java job runs them.
            coap)      case "$arg" in
                           load) TMPDIR="$tmp" examples/coap/run.sh --no-build -s load --load-seconds 2 --max-errors 1 \
                                     -o "$dir/coap-load" java python go c cpp csharp rust >"$log" 2>&1 ;;
                           s3)   if command -v versitygw >/dev/null 2>&1; then
                                     TMPDIR="$tmp" examples/coap/run.sh --no-build -s s3 --load-seconds 3 --max-errors 1 \
                                         -o "$dir/coap-s3" java >"$log" 2>&1
                                 else echo "coap s3: skipped, versitygw not installed" >"$log"
                                     [[ -z "${CDDLC_REQUIRE_TOOLS:-}" ]]; fi ;;
                           *)    TMPDIR="$tmp" examples/coap/run.sh -s "$arg" -o "$dir/coap-$name" java python go c cpp csharp rust >"$log" 2>&1 ;;
                       esac ;;
            interop)   TMPDIR="$tmp" scripts/interop.sh "$arg" "$cddlc" >"$log" 2>&1 ;;
            fuzz)      TMPDIR="$tmp" "${CDDLC_PYTHON:-python3}" scripts/schema-fuzz.py --cddl "$arg" \
                           --cddlc "$cddlc" --work "$tmp/$name" --count "${CDDLC_FUZZ_COUNT:-30}" \
                           ${CDDLC_FUZZ_SEED:+--seed "$CDDLC_FUZZ_SEED"} >"$log" 2>&1 ;;
        esac; } </dev/null
        rc=$?
        # The report outlives the group's TMPDIR.
        if [[ "$kind" == fuzz ]]; then
            cp "$tmp/$name/report.md" "$dir/$name.report.md" 2>/dev/null
            cp "$tmp/$name/report.json" "$dir/$name.report.json" 2>/dev/null
        fi
        # Passed, but with something left out for a missing toolchain or tool:
        # what the PR's checks would fail (--ci fails it here too).
        skipped=""
        (( rc == 0 )) && grep -qE '(^|[ :])(SKIP \(|skipped)' "$log" 2>/dev/null && skipped=skipped
        echo "$name $rc $(( $(date +%s) - start )) $skipped" >>"$dir/status"
        printf 'test-all: %-8s %-22s %s (%ss)\n' "$g" "$name" "$( (( rc == 0 )) && echo "ok${skipped:+ (some skipped)}" || echo "FAIL ($rc)")" "$(( $(date +%s) - start ))"
    done < <(steps_of "$g")
}

# ── Other machines ────────────────────────────────────────────────────────────

# Minutes a group's steps take, measured on 8 CPUs: what the groups are shared by.
weight() {
    case "$1" in
        rust) echo 20 ;; nodejs) echo 17 ;; java) echo 16 ;; dart) echo 11 ;;
        cpp) echo 8 ;; csharp) echo 8 ;; c) echo 5 ;; package) echo 6 ;; format) echo 4 ;; *) echo 1 ;;
    esac
}

# bash before 4.4 takes "${a[@]}" of an empty array for an unset variable
# under `set -u`: ${a[@]+"${a[@]}"} expands to nothing instead.
ssh_opts=(-o BatchMode=yes -o ConnectTimeout=10)

# A command line for the host's shell: ssh joins its arguments with spaces,
# so each is quoted.
rcmd() {
    local s="" a
    for a in "$@"; do s+="$(printf '%q' "$a") "; done
    echo "$s"
}
remote_root="${CDDLC_TEST_REMOTE_DIR:-~/cddlc-dist-build}"
branch="$(git rev-parse --abbrev-ref HEAD)"
branch_dir="$(printf '%s' "$branch" | tr -c 'A-Za-z0-9._-' '_')"

# This branch's commit the hosts can fetch: its upstream when that's pushed
# and behind it, else where it left origin/main.
base_commit() {
    local up
    if up="$(git rev-parse --verify -q '@{u}' 2>/dev/null)" && git merge-base --is-ancestor "$up" HEAD; then
        echo "$up"
    else
        git merge-base HEAD origin/main
    fi
}

# Brings a host's checkout to this one: `base`, then every file that differs.
sync_host() {
    local host="$1" base="$2" log="$3" url
    url="$(git remote get-url origin)"
    ssh "${ssh_opts[@]}" "$host" "$(rcmd bash -s -- "$remote_root" "$branch_dir" "$url" "$base")" >>"$log" 2>&1 <<'EOS' || return 1
set -eu
root="${1/#\~/$HOME}"; dir="$root/$2"
mkdir -p "$dir"
# One run per checkout at a time; a lock older than 6 hours is stale.
if ! mkdir "$dir/.lock" 2>/dev/null; then
    if [ -n "$(find "$dir/.lock" -maxdepth 0 -mmin +360 2>/dev/null)" ]; then
        rm -rf "$dir/.lock"; mkdir "$dir/.lock"
    else
        echo "busy: another run holds $dir/.lock"; exit 1
    fi
fi
[ -d "$dir/repo/.git" ] || git clone -q "$3" "$dir/repo"
cd "$dir/repo"
git fetch -q origin
git checkout -q --force --detach "$4"
git clean -q -fd
EOS
    # Files that differ here from `base`: committed, uncommitted and untracked.
    { git diff --name-only --diff-filter=d -z "$base"; git ls-files -z --others --exclude-standard; } \
        | tar --null -T - -cf - 2>>"$log" \
        | ssh "${ssh_opts[@]}" "$host" "cd $remote_root/$branch_dir/repo && tar -xf -" >>"$log" 2>&1 || return 1
    # No -r (GNU): with no files, `rm -f --` does nothing.
    git diff --name-only --diff-filter=D -z "$base" \
        | ssh "${ssh_opts[@]}" "$host" "cd $remote_root/$branch_dir/repo && xargs -0 rm -f --" >>"$log" 2>&1 || return 1
}

# A host's directory in this run: <run>/<kind>/<host>.
host_dir() {
    echo "$out/$1/$(printf '%s' "$2" | tr -c 'A-Za-z0-9._-' '_')"
}

# Syncs `host`, runs `groups` there with its own scripts/test-all.sh, and copies
# its logs to `got`. When it can't log in or sync, says so, ending with `what`
# (what happens instead), and returns 1.
remote_test_all() {
    local host="$1" got="$2" log="$3" what="$4"; shift 4
    local groups=("$@") base run
    # BatchMode: a host that would ask for a password or passphrase fails here.
    if ! ssh "${ssh_opts[@]}" "$host" true >>"$log" 2>&1; then
        echo "test-all: $host: can't log in without a password (ssh -o BatchMode=yes $host true), $what (see $log)"
        echo "test-all:   set up a key: ssh-copy-id $host; to keep keys the same on every machine, chezmoi (https://www.chezmoi.io) syncs dotfiles, private keys encrypted (chezmoi add --encrypt ~/.ssh/id_ed25519)"
        return 1
    fi
    base="$(base_commit)"
    echo "test-all: $host: syncing (base $(git rev-parse --short "$base"), ${groups[*]})"
    if ! sync_host "$host" "$base" "$log"; then
        echo "test-all: $host: can't sync, $what (see $log)"
        return 1
    fi
    run="$(basename "$out")"
    local env=()
    for v in CDDLC_REQUIRE_TOOLS CDDLC_REQUIRE_REGISTRIES CDDLC_NETWORK_RETRIES; do
        [[ -n "${!v:-}" ]] && env+=("$v=${!v}")
    done
    ssh "${ssh_opts[@]}" "$host" "$(rcmd bash -s -- "$remote_root" "$branch_dir" "$run" "$interop" \
        "${CDDLC_TEST_REMOTE_ENV:-} ${env[*]+${env[*]}}" "${groups[@]}")" <<'EOS' 2>&1 | tee -a "$log" | awk -v h="[$host]" '/^test-all:/ { sub(/^test-all:/, "test-all: " h); print; fflush() }'
root="${1/#\~/$HOME}"; dir="$root/$2"; run="$3"; interop="$4"; envs="$5"; shift 5
cd "$dir/repo" || exit 1
flags=(); [ "$interop" = 1 ] || flags+=(--no-interop)
env CDDLC_TEST_HOSTS= CDDLC_TEST_PLATFORMS= $envs scripts/test-all.sh -o "$dir/out/$run" ${flags[@]+"${flags[@]}"} "$@"
rc=$?
rmdir "$dir/.lock" 2>/dev/null
exit $rc
EOS
    mkdir -p "$got"
    ssh "${ssh_opts[@]}" "$host" "cd $remote_root/$branch_dir/out/$run 2>/dev/null && tar -cf - ." 2>>"$log" | tar -C "$got" -xf - 2>>"$log"
    return 0
}

# Runs `groups` on `host` and copies their logs back; prints the groups it
# couldn't run there to `fallback`.
run_remote() {
    local host="$1" fallback="$2"; shift 2
    local groups=("$@") hdir
    hdir="$(host_dir hosts "$host")"
    mkdir -p "$hdir"
    if ! remote_test_all "$host" "$hdir/out" "$hdir/remote.log" "running ${groups[*]} here" "${groups[@]}"; then
        printf '%s\n' "${groups[@]}" >>"$fallback"
        return 0
    fi
    # The host's logs, under this run's layout; a group it didn't finish
    # runs here.
    local got="$hdir/out"
    for g in "${groups[@]}"; do
        if [[ -s "$got/$g/status" ]]; then
            rm -rf "${out:?}/$g"
            mv "$got/$g" "$out/$g"
            echo "$host" >"$out/$g/host"
        else
            echo "test-all: $host: no results for $g, running it here"
            echo "$g" >>"$fallback"
        fi
    done
}

# A platform host (dgtlrift/cddlc#216): every group, its logs in
# <run>/platforms/<host>/. No fallback: a platform that can't be reached is
# marked unavailable, and the summary reports it.
run_platform() {
    local host="$1"; shift
    local pdir
    pdir="$(host_dir platforms "$host")"
    mkdir -p "$pdir"
    echo "$host" >"$pdir/host"
    if ! remote_test_all "$host" "$pdir" "$pdir/remote.log" "so its platform isn't tested" "$@"; then
        : >"$pdir/unavailable"
    fi
    return 0
}

# ── Run, at most $jobs groups at once ─────────────────────────────────────────

started=$(date +%s)

# Share the groups: longest first, each to the machine with the least so far.
# Slot 0 is this machine, slot i the i-th host; load and share are indexed
# by slot (no associative arrays: bash 3.2).
sorted=()
while read -r g; do sorted+=("$g"); done < <(for g in "${want[@]}"; do echo "$(weight "$g") $g"; done | sort -k1,1nr -s | awk '{print $2}')
want=("${sorted[@]}")
slots=(local ${hosts[@]+"${hosts[@]}"})
load=() share=()
for i in "${!slots[@]}"; do load[i]=0; share[i]=""; done
for g in "${want[@]}"; do
    best=0
    for i in "${!slots[@]}"; do (( load[i] < load[best] )) && best=$i; done
    # The external schemas are on this machine.
    [[ "$g" == schema-fuzz ]] && best=0
    load[best]=$(( load[best] + $(weight "$g") ))
    share[best]+="$g "
done
fallback="$out/fallback"
: >"$fallback"
remotes=()
for i in "${!slots[@]}"; do
    (( i > 0 )) && [[ -n "${share[i]}" ]] || continue
    # shellcheck disable=SC2086
    run_remote "${slots[i]}" "$fallback" ${share[i]} &
    remotes+=($!)
done
local_groups=()
read -r -a local_groups <<<"${share[0]}"
# Each platform host runs every group, but schema-fuzz: the external schemas
# are on this machine.
platform_groups=()
for g in "${want[@]}"; do [[ "$g" == schema-fuzz ]] || platform_groups+=("$g"); done
platform_pids=()
if (( ${#platform_groups[@]} )); then
    for p in ${platforms[@]+"${platforms[@]}"}; do
        run_platform "$p" "${platform_groups[@]}" &
        platform_pids+=($!)
    done
fi

started=${started:-$(date +%s)}
# At most $jobs groups at once. `wait -n` is bash 4.3, so this polls the
# running jobs instead (the groups take minutes; a second's delay is nothing).
run_local() {
    local g
    for g in "$@"; do
        while (( $(jobs -pr | wc -l) >= jobs )); do sleep 1; done
        run_group "$g" &
    done
    wait
}
run_local ${local_groups[@]+"${local_groups[@]}"} &
local_pid=$!
for p in ${remotes[@]+"${remotes[@]}"}; do wait "$p"; done
wait "$local_pid"
# Groups a host couldn't run.
if [[ -s "$fallback" ]]; then
    again=()
    while read -r g; do again+=("$g"); done <"$fallback"
    # In the background, as above, so the platform hosts' jobs, still
    # running, don't count against $jobs.
    run_local "${again[@]}" &
    wait $!
fi
for p in ${platform_pids[@]+"${platform_pids[@]}"}; do wait "$p"; done

# ── Summary ───────────────────────────────────────────────────────────────────

failed=0
skips=()
summary="$out/summary.txt"
{
    echo
    printf '%-10s %-22s %-6s %-7s %s\n' group step result seconds where
} >"$summary"
for g in "${want[@]}"; do
    while read -r name rc secs skip; do
        if (( rc != 0 )); then res=FAIL; failed=1
        elif [[ -n "$skip" ]]; then res=SKIP; skips+=("$g/$name: $out/$g/$name.log")
        else res=ok; fi
        where=local; [[ -s "$out/$g/host" ]] && where="$(cat "$out/$g/host")"
        printf '%-10s %-22s %-6s %-7s %s\n' "$g" "$name" "$res" "$secs" "$where" >>"$summary"
    done <"$out/$g/status"
    # A step the group never got to is no pass.
    while read -r kind arg; do
        name="$(step_name "$kind" "$arg")"
        if ! awk -v n="$name" '$1 == n { f = 1 } END { exit !f }' "$out/$g/status" 2>/dev/null; then
            printf '%-10s %-22s %-6s %-7s %s\n' "$g" "$name" "NONE" "-" "never ran" >>"$summary"
            failed=1
        fi
    done < <(steps_of "$g")
done

# Each step against each platform (dgtlrift/cddlc#216): this machine (with any
# CDDLC_TEST_HOSTS) first, then each platform host.
if (( ${#platforms[@]} )); then
    cols=("$out") labels=("$(cat "$out/platform")") places=("this machine")
    for p in "${platforms[@]}"; do
        d="$(host_dir platforms "$p")"
        cols+=("$d")
        # A host that didn't run: its name.
        labels+=("$(cat "$d/platform" 2>/dev/null || echo "$p")")
        places+=("$p")
    done
    # The same platform twice (two Linux hosts): numbered.
    for i in "${!labels[@]}"; do
        n=1
        for (( j = 0; j < i; j++ )); do [[ "${labels[j]%#*}" == "${labels[i]}" ]] && n=$(( n + 1 )); done
        (( n > 1 )) && labels[i]="${labels[i]}#$n"
    done
    w=10
    for l in "${labels[@]}"; do (( ${#l} + 2 > w )) && w=$(( ${#l} + 2 )); done
    problems=()
    {
        echo
        echo "platforms:"
        for i in "${!cols[@]}"; do
            note=""
            [[ -e "${cols[i]}/unavailable" ]] && note=" (unavailable: see ${cols[i]}/remote.log)"
            printf '  %-*s %s%s\n' "$w" "${labels[i]}" "${places[i]}" "$note"
        done
        echo
        printf '%-34s' step
        for l in "${labels[@]}"; do printf ' %-*s' "$w" "$l"; done | sed 's/ *$//'
        echo
        for g in "${want[@]}"; do
            while read -r kind arg; do
                name="$(step_name "$kind" "$arg")"
                row="$(printf '%-34s' "$g/$name")"
                for i in "${!cols[@]}"; do
                    col="${cols[i]}"
                    if (( i > 0 )) && [[ "$g" == schema-fuzz ]]; then
                        cell="n/a"
                    elif [[ -e "$col/unavailable" ]]; then
                        cell="unavailable"
                    else
                        rc="$(awk -v n="$name" '$1 == n { print $2 }' "$col/$g/status" 2>/dev/null | tail -1)"
                        case "$rc" in
                            0) cell=ok ;;
                            "") cell="no result" ;;
                            *) cell=FAIL ;;
                        esac
                    fi
                    row+="$(printf ' %-*s' "$w" "$cell")"
                    case "$cell" in
                        ok|n/a) ;;
                        *)
                            failed=1
                            log="$col/$g/$name.log"
                            [[ -e "$log" ]] || log="$col/prep.log"
                            [[ -e "$log" ]] || log="$col/remote.log"
                            problems+=("${labels[i]} $g/$name: $cell, $log") ;;
                    esac
                done
                echo "$row" | sed 's/ *$//'
            done < <(steps_of "$g")
        done
        if (( ${#problems[@]} )); then
            echo
            echo "failures:"
            printf '  %s\n' "${problems[@]}"
        fi
        # The same bytes everywhere (dgtlrift/cddlc#217): each platform's
        # snapshot against this machine's.
        if [[ " ${want[*]} " == *" workspace "* ]]; then
            echo
            echo "same bytes (scripts/snapshot.sh), against ${labels[0]}:"
            for (( i = 1; i < ${#cols[@]}; i++ )); do
                if [[ ! -s "$out/workspace/snapshot/manifest.txt" ]]; then
                    echo "  ${labels[i]}: not compared, no snapshot here"
                    failed=1
                elif [[ ! -s "${cols[i]}/workspace/snapshot/manifest.txt" ]]; then
                    echo "  ${labels[i]}: not compared, no snapshot there"
                    failed=1
                elif cmp -s "$out/workspace/snapshot/manifest.txt" "${cols[i]}/workspace/snapshot/manifest.txt"; then
                    echo "  ${labels[i]}: same ($(wc -l <"$out/workspace/snapshot/manifest.txt" | tr -d ' ') files)"
                else
                    failed=1
                    echo "  ${labels[i]}: DIFFERENT; each side's files are in <dir>/workspace/snapshot/tree.tar.gz"
                    scripts/snapshot.sh --compare "$out/workspace/snapshot" "${cols[i]}/workspace/snapshot" \
                        | sed 's/^/    /'
                fi
            done
        fi
    } >>"$summary"
fi

if (( ${#skips[@]} )); then
    {
        echo
        echo "not checked here, but run by the PR's checks, which may fail them:"
        printf '  %s\n' "${skips[@]}"
        echo "  (left out with --skip, or a toolchain missing; --ci fails the latter)"
    } >>"$summary"
fi
{
    echo
    echo "wall time: $(( $(date +%s) - started ))s; logs: $out/<group>/<step>.log"
    (( ${#platforms[@]} )) && echo "platform hosts' logs: $out/platforms/<host>/<group>/<step>.log; each platform: platform.txt"
} >>"$summary"
cat "$summary"
exit $failed
