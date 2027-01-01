#!/usr/bin/env bash
# Runs the CoAP reference applications against each other, over every transport.
#
#   examples/coap/run.sh [options] [LANG...]
#
# Scenarios (-s, comma-separated; default all three):
#   loopback  each app's server and client in one process (`<app> loopback`)
#   local     each app's server, and each app's client in another process, on this machine
#   remote    with CDDLC_TEST_HOSTS set: each app's server on each host, with this
#             machine's clients; and each app's server here, with each host's clients
#   load      not by default: each app that has a load test (`<app> load`) runs it
#             against each app's server, over each transport, here and, with
#             CDDLC_TEST_HOSTS, against each host's servers and from each host
#   s3        not by default: the CoAP → S3 pipeline (s3/README.md) on this machine,
#             with versitygw as the store (VERSITYGW, or versitygw on PATH):
#             the Java gateway and consumer, then the load test's /s3 phases
#             (--load-clients, --load-seconds and --max-errors apply)
#
# Transports (-t, comma-separated; default all):
#   clear text:  udp (coap://), tcp (coap+tcp://), sctp (coap+sctp://)
#   cipher text: dtls (coaps://), tls (coaps+tcp://), dtls-sctp (coaps+sctp://),
#                dtls-group-sctp (coaps+sctp-group://,
#                group DTLS over SCTP multicast; experimental)
# The secure ones authenticate both ends with certificates from one test CA
# (pki/make-pki.sh): mutual DTLS and mutual TLS. An app that can't do a
# transport says so, and the run reports it as SKIP.
#
# Options:
#   -s LIST       scenarios
#   -t LIST       transports
#   -o DIR        where the run's logs, certificates and results go
#                 (default target/coap-run/<time>-<pid>)
#   --no-build    use the apps as already built
#   --load-clients N, --load-seconds S, --load-rate R, --max-errors PCT
#                 the load test's concurrent clients (8), length of each phase
#                 (10 s), total requests per second (none: each client sends
#                 when answered), and the error rate in percent that still
#                 passes (0.1)
#   --mcast-if IFACE
#                 the interface for the load test's multicast phase (also
#                 CDDLC_COAP_MCAST_IF); without one, that phase is SKIP.
#                 Multicast reaches every host on the link: 50 requests a
#                 second, to an administratively scoped group (239.255.56.83).
#   LANG...       the apps to run (default: every app this script knows: java python go c cpp csharp rust)
#
# Environment:
#   CDDLC                  the cddlc the builds run (default: target/debug/cddlc,
#                          built if missing, else cddlc on PATH)
#   CDDLC_TEST_HOSTS       hosts for the remote scenario, as user@hostname, separated
#                          by spaces or commas; unset or empty skips it
#   CDDLC_TEST_REMOTE_DIR  where each host keeps a run's files (default ~/cddlc-dist-build);
#                          a run uses <dir>/coap/<run> and removes it when done
#   CDDLC_COAP_SSH         the ssh command (default ssh), e.g. to add -i KEY
#
# A host needs ssh without a password prompt (ssh -o BatchMode=yes user@host true),
# each app's runtime (Java: java 17 or later), and the ports reachable both ways:
# the servers listen on ports the system picks, so a firewall between the
# machines must let UDP and TCP through between them.
#
# Certificates for the remote scenario: this machine makes the run's CA and
# keeps its key. Each host gets its own key and certificate, for the name and
# address this machine reaches it at, and the CA's certificate; this machine's
# certificate names the address each host sees it at. Nothing else is shared,
# and everything is removed from the host at the end of the run.
#
# Exit status: 0 when nothing failed (a SKIP isn't a failure), 1 otherwise.
set -uo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
all_langs=(java python go c cpp csharp rust)

scenarios="loopback,local,remote"
transports="udp,tcp,sctp,dtls,tls,dtls-sctp,dtls-group-sctp"
out=""
build=1
langs=()
load_args=()
load_seconds=10   # each load test's default, per phase
s3_args=()
mcast_if="${CDDLC_COAP_MCAST_IF:-}"
while [[ $# -gt 0 ]]; do
    case "$1" in
        -s) scenarios="$2"; shift 2 ;;
        -t) transports="$2"; shift 2 ;;
        -o) out="$2"; shift 2 ;;
        --no-build) build=0; shift ;;
        --load-clients) load_args+=(--clients "$2"); s3_args+=(--clients "$2"); shift 2 ;;
        --load-seconds) load_args+=(--seconds "$2"); s3_args+=(--seconds "$2"); load_seconds="$2"; shift 2 ;;
        --load-rate) load_args+=(--rate "$2"); shift 2 ;;
        --max-errors) load_args+=(--max-errors "$2"); s3_args+=(--max-errors "$2"); shift 2 ;;
        --mcast-if) mcast_if="$2"; shift 2 ;;
        -h|--help) sed -n '2,/^set -uo/p' "$0" | grep '^#' | sed 's/^# \{0,1\}//'; exit 0 ;;
        -*) echo "run.sh: unknown option $1" >&2; exit 2 ;;
        *) langs+=("$1"); shift ;;
    esac
done
[[ ${#langs[@]} -gt 0 ]] || langs=("${all_langs[@]}")
run="$(date +%Y%m%d-%H%M%S)-$$"
out="${out:-$repo/target/coap-run/$run}"
mkdir -p "$out/logs"
results="$out/results.tsv"
: >"$results"
ssh_cmd=(${CDDLC_COAP_SSH:-ssh} -o BatchMode=yes -o ConnectTimeout=10)
has() { [[ ",$1," == *",$2,"* ]]; }
say() { echo "coap: $*"; }

# ── The apps ──────────────────────────────────────────────────────────────────
# Each app has:
#   needs_<lang>          prints what this machine is missing to build and run it
#   build_<lang>          builds it
#   app_<lang>            sets APP to the command that runs it here
#   stage_<lang> DIR      copies what a host needs into DIR
#   remote_needs_<lang>   a host command printing what the host is missing
#   remote_setup_<lang>   (optional) a host command, run in DIR once it's copied
#   remote_<lang>         the host command that runs it, from DIR

needs_java() {
    command -v java >/dev/null || echo "java (a JDK 17 or later)"
    command -v mvn >/dev/null || echo "mvn (Maven)"
}
build_java() { (cd "$here/java" && mvn -q -B package -Dcddlc="$CDDLC"); }
app_java() { APP=(java -jar "$here/java/target/coap-device.jar"); }
can_load_java() { :; }
can_load_go() { :; }
can_load_python() { :; }
can_load_rust() { :; }
can_load_c() { :; }
can_load_cpp() { :; }
stage_java() { cp "$here/java/target/coap-device.jar" "$1/"; }
remote_needs_java() { echo "command -v java >/dev/null || echo 'java (17 or later)'"; }
remote_java() { echo "java -jar coap-device.jar"; }

# Python: aiocoap. The generated module and the fixtures go to a host as they
# are; its own pip installs aiocoap and cbor2 there (cbor2 is compiled code).
py_ok='import sys; sys.exit(sys.version_info < (3, 11))'
needs_python() {
    python3 -c "$py_ok" 2>/dev/null || echo "python3 (3.11 or later)"
    python3 -m pip --version >/dev/null 2>&1 || echo "pip (python3 -m pip)"
}
build_python() { CDDLC="$CDDLC" "$here/python/build.sh"; }
app_python() { APP=("$here/python/coap-device"); }
stage_python() {
    tar -C "$here/python" --exclude=./build/lib --exclude=__pycache__ -cf - . | tar -C "$1" -xf -
}
remote_needs_python() {
    echo "python3 -c '$py_ok' 2>/dev/null || echo 'python3 (3.11 or later)'; python3 -m pip --version >/dev/null 2>&1 || echo 'pip (python3 -m pip)'"
}
remote_setup_python() { echo "./build.sh libs"; }
remote_python() { echo "./coap-device"; }

# Go: go-coap. A static binary, built here for the host's platform
# (host_goos and host_goarch, from its uname), so the host needs nothing.
needs_go() { command -v go >/dev/null || echo "go (1.26 or later, or GOTOOLCHAIN=auto)"; }
build_go() { CDDLC="$CDDLC" "$here/go/build.sh"; }
app_go() { APP=("$here/go/build/coap-device"); }
stage_go() {
    (cd "$here/go" && CGO_ENABLED=0 GOOS="$host_goos" GOARCH="$host_goarch" \
        go build -trimpath -o "$1/coap-device" .)
}
remote_needs_go() { echo "true"; }
remote_go() { echo "./coap-device"; }

# C: libcoap with OpenSSL. A host builds it from the generated code sent to it
# (./build.sh app), and builds libcoap too if it hasn't one.
c_tools='for t in cc cmake pkg-config curl; do command -v $t >/dev/null || echo $t; done; [ -e /usr/include/openssl/ssl.h ] || pkg-config --exists openssl || echo "OpenSSL headers (libssl-dev)"'
needs_c() { bash -c "$c_tools"; }
build_c() { CDDLC="$CDDLC" "$here/c/build.sh"; }
app_c() { APP=("$here/c/build/coap-device"); }
stage_c() {
    tar -C "$here/c" --exclude=./build/cmake --exclude=./build/libcoap --exclude=./build/coap-device -cf - . \
        | tar -C "$1" -xf -
    mkdir -p "$1/fixtures"
    cp "$here"/schema/fixtures/*.cbor "$1/fixtures/"
}
remote_needs_c() { echo "$c_tools"; }
remote_setup_c() { echo "./build.sh app"; }
remote_c() { echo "env COAP_FIXTURES=fixtures build/coap-device"; }

# C++: libcoap with OpenSSL, as for C, through a small RAII layer. A host
# builds it from the generated code sent to it (./build.sh app), and builds
# libcoap too if it hasn't one.
cpp_tools='for t in c++ cmake pkg-config curl; do command -v $t >/dev/null || echo $t; done; [ -e /usr/include/openssl/ssl.h ] || pkg-config --exists openssl || echo "OpenSSL headers (libssl-dev)"'
needs_cpp() { bash -c "$cpp_tools"; }
build_cpp() { CDDLC="$CDDLC" "$here/cpp/build.sh"; }
app_cpp() { APP=("$here/cpp/build/coap-device"); }
stage_cpp() {
    tar -C "$here/cpp" --exclude=./build/cmake --exclude=./build/libcoap --exclude=./build/coap-device -cf - . \
        | tar -C "$1" -xf -
    mkdir -p "$1/fixtures"
    cp "$here"/schema/fixtures/*.cbor "$1/fixtures/"
}
remote_needs_cpp() { echo "$cpp_tools"; }
remote_setup_cpp() { echo "./build.sh app"; }
remote_cpp() { echo "env COAP_FIXTURES=fixtures build/coap-device"; }

# C#: Com.AugustCellars.CoAP on .NET 8. A host builds it from the generated
# project sent to it (./build.sh app); NuGet fetches the library there.
needs_csharp() { command -v dotnet >/dev/null || echo "dotnet (the .NET 8 SDK)"; }
build_csharp() { CDDLC="$CDDLC" "$here/csharp/build.sh"; }
app_csharp() { APP=("$here/csharp/coap-device"); }
stage_csharp() {
    tar -C "$here/csharp" --exclude=./build/app --exclude=./build/obj --exclude=./obj --exclude=./bin \
        --exclude='./build/generated/*/src/obj' --exclude='./build/generated/*/src/bin' -cf - . | tar -C "$1" -xf -
    mkdir -p "$1/fixtures"
    cp "$here"/schema/fixtures/*.cbor "$1/fixtures/"
}
remote_needs_csharp() { echo "command -v dotnet >/dev/null || echo 'dotnet (the .NET 8 SDK)'"; }
remote_setup_csharp() { echo "./build.sh app"; }
remote_csharp() { echo "env COAP_FIXTURES=fixtures ./coap-device"; }

# Rust: coap-rs and webrtc-dtls; cddlc generates the types in build.rs. A host
# gets the binary built here when it's the same platform (building there
# would need cddlc's source, which build.rs uses).
needs_rust() { command -v cargo >/dev/null || echo "cargo (Rust)"; }
build_rust() { (cd "$here/rust" && cargo build -q); }
app_rust() { APP=("$here/rust/target/debug/coap-device"); }
stage_rust() {
    local here_os here_arch
    read -r here_os here_arch <<<"$(uname -s -m)"
    if [[ "$(echo "$here_os" | tr 'A-Z' 'a-z')" != "$host_goos" || "$here_arch" != "$host_arch" ]]; then
        echo "the Rust app is built for $here_os $here_arch; the host is $host_os $host_arch"
        return 1
    fi
    cp "$here/rust/target/debug/coap-device" "$1/"
    mkdir -p "$1/fixtures"
    cp "$here"/schema/fixtures/*.cbor "$1/fixtures/"
}
remote_needs_rust() { echo "true"; }
remote_rust() { echo "env COAP_FIXTURES=fixtures ./coap-device"; }

# ── Results ───────────────────────────────────────────────────────────────────
# results.tsv: scenario, server, client, transport, PASS/FAIL/SKIP, detail.

# Reads an app's PASS/FAIL/SKIP lines on stdin; one row per transport.
record() {
    local scenario="$1" server="$2" client="$3" log="$4"
    awk -v sc="$scenario" -v sv="$server" -v cl="$client" '
        /^(PASS|FAIL) / {
            split($0, w, " "); t = w[2]
            if (!(t in st)) { order[++n] = t; st[t] = "PASS"; steps[t] = 0 }
            steps[t]++
            if (w[1] == "FAIL" && st[t] == "PASS") { st[t] = "FAIL"; sub(/^FAIL [^ ]+ /, ""); why[t] = $0 }
        }
        /^SKIP / {
            t = $2; sub(/:$/, "", t)
            if (!(t in st)) order[++n] = t
            st[t] = "SKIP"; why[t] = $0; sub(/^SKIP [^ ]+ /, "", why[t])
        }
        END {
            for (i = 1; i <= n; i++) {
                t = order[i]
                d = st[t] == "PASS" ? steps[t] " steps" : why[t]
                printf "%s\t%s\t%s\t%s\t%s\t%s\n", sc, sv, cl, t, st[t], d
            }
        }' "$log" >>"$results"
}

# A row for something that didn't run at all.
row() { printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$@" >>"$results"; }

# ── Servers ───────────────────────────────────────────────────────────────────
# A server runs with its stdin on a FIFO: closing it stops the server, here or
# on a host through ssh. It prints LISTEN <uri> lines, then READY.

declare -A srv_pid srv_fd
start_server() { # id log cmd...
    local id="$1" log="$2"; shift 2
    local fifo="$out/$id.stdin"
    rm -f "$fifo"; mkfifo "$fifo"
    "$@" <"$fifo" >"$log" 2>&1 &
    srv_pid[$id]=$!
    exec {fd}>"$fifo"
    srv_fd[$id]=$fd
    local i
    for ((i = 0; i < 600; i++)); do
        grep -q '^READY' "$log" 2>/dev/null && return 0
        kill -0 "${srv_pid[$id]}" 2>/dev/null || return 1
        sleep 0.1
    done
    return 1
}

stop_server() { # id
    local id="$1" fd="${srv_fd[$1]:-}" pid="${srv_pid[$1]:-}" i
    [[ -n "$fd" ]] && exec {fd}>&-
    if [[ -n "$pid" ]]; then
        for ((i = 0; i < 100; i++)); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
        kill "$pid" 2>/dev/null
        # A server can ignore SIGTERM (a JVM out of heap won't finish its
        # shutdown), so don't wait on it forever.
        for ((i = 0; i < 50; i++)); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
        kill -9 "$pid" 2>/dev/null
        wait "$pid" 2>/dev/null
    fi
    rm -f "$out/$id.stdin"
    unset 'srv_pid[$1]' 'srv_fd[$1]'
}

cleanup() {
    local id
    for id in "${!srv_pid[@]}"; do stop_server "$id"; done
}
trap cleanup EXIT

# Runs a client's scenario against each LISTEN uri in a server's log.
clients_against() { # scenario server-label server-log client-label client-cmd...
    local scenario="$1" sv="$2" slog="$3" cl="$4"; shift 4
    local uri t log
    while read -r _ uri; do
        t="$(transport_of "$uri")"
        log="$out/logs/$scenario-$sv-$cl-$t.log"
        timeout 300 "$@" scenario --uri "$uri" >"$log" 2>&1
        if ! grep -qE '^(PASS|FAIL|SKIP) ' "$log"; then
            row "$scenario" "$sv" "$cl" "$t" FAIL "no result (see $log)"
        else
            record "$scenario" "$sv" "$cl" "$log"
        fi
    done < <(grep '^LISTEN ' "$slog")
    # The transports the server skipped.
    while read -r _ t why; do
        row "$scenario" "$sv" "$cl" "${t%:}" SKIP "server: $why"
    done < <(grep '^SKIP ' "$slog")
}

# Mutual authentication: a client whose certificate the server's CA didn't
# issue gets no answer over each secure transport.
untrusted_against() { # scenario server-label server-log client-label client-cmd...
    local scenario="$1" sv="$2" slog="$3" cl="$4"; shift 4
    local uri t log
    while read -r _ uri; do
        t="$(transport_of "$uri")"
        [[ "$uri" == coaps* ]] || continue
        log="$out/logs/$scenario-$sv-$cl-$t-untrusted.log"
        timeout 120 "$@" client --uri "$uri" --timeout-ms 5000 get-config >"$log" 2>&1
        if grep -q '^2\.05' "$log"; then
            row "$scenario" "$sv" "$cl" "$t" FAIL "accepted a client certificate from another CA (see $log)"
        else
            row "$scenario" "$sv" "$cl" "$t" PASS "rejected a client certificate from another CA"
        fi
    done < <(grep '^LISTEN ' "$slog")
}

# Each app's capabilities (`<app> capabilities`): "<role> <feature> yes" or
# "<role> <feature> no <why>", cached per run.
caps_of() { # lang
    local f="$out/caps-$1.txt"
    if [[ ! -s "$f" ]]; then
        local saved=("${APP[@]}")
        "app_$1"
        "${APP[@]}" capabilities >"$f" 2>/dev/null || : >"$f"
        APP=("${saved[@]}")
    fi
    cat "$f"
}

# A capability's line for a role: "yes", or "no <why>", or "no (not listed)".
cap() { # lang role feature
    local l
    l="$(caps_of "$1" | awk -v r="$2" -v f="$3" '$1 == r && $2 == f { $1 = ""; $2 = ""; sub(/^  /, ""); print; exit }')"
    echo "${l:-no (not listed)}"
}

LOAD_FEATURES=(con non observe dedup block multicast oscore)

# The load test from a client against each LISTEN uri in a server's log. It
# runs the phases both the client's and the server's app have (the rest are a
# SKIP row each), and prints a LOAD or SKIP line per phase: a row each, and the
# LOAD lines in load.tsv.
load_against() { # scenario server-label server-log server-lang client-label client-lang client-cmd...
    local scenario="$1" sv="$2" slog="$3" slang="$4" cl="$5" clang="$6"; shift 6
    local uri t log line f c sc features=() label
    for f in "${LOAD_FEATURES[@]}"; do
        c="$(cap "$clang" client "$f")" sc="$(cap "$slang" server "$f")"
        if [[ $c == yes && $sc == yes ]]; then
            features+=("$f")
        elif [[ $c != yes ]]; then
            row "$scenario" "$sv" "$cl" "*/$f" SKIP "the $clang load test: ${c#no }"
        else
            row "$scenario" "$sv" "$cl" "*/$f" SKIP "the $slang server: ${sc#no }"
        fi
    done
    local mc=()
    [[ " ${features[*]} " == *" multicast "* && ${#mcast_args[@]} -gt 0 && "$sv" != *@* && "$cl" != *@* ]] && mc=("${mcast_args[@]}")
    while read -r _ uri; do
        t="$(transport_of "$uri")"
        log="$out/logs/load-$sv-$cl-$t.log"
        # Long enough for every phase and its setup; a hung load test is
        # stopped (SIGTERM) rather than holding the run up.
        timeout "$(awk -v s="$load_seconds" 'BEGIN { print int(300 + 20 * s) }')" "$@" load --uri "$uri" --features "$(IFS=,; echo "${features[*]}")" "${mc[@]}" "${load_args[@]}" >"$log" 2>&1
        if ! grep -qE '^(LOAD|SKIP) ' "$log"; then
            row "$scenario" "$sv" "$cl" "$t" FAIL "no result (see $log)"
            continue
        fi
        while read -r line; do
            label="$(echo "$line" | awk '{print $2}')"
            if [[ $line == SKIP* ]]; then
                row "$scenario" "$sv" "$cl" "${label%:}" SKIP "${line#SKIP * }"
                continue
            fi
            printf '%s\t%s\t%s\t%s\n' "$scenario" "$sv" "$cl" "${line#LOAD }" >>"$out/load.tsv"
            local detail
            detail="$(echo "$line" | grep -oE '(rps|nps|p99_ms|errors|timeouts|notifications|duplicates|processed|answered)=[0-9.]+' | paste -sd' ' -)"
            row "$scenario" "$sv" "$cl" "$label" "$(echo "$line" | grep -q 'result=PASS' && echo PASS || echo FAIL)" "$detail"
        done < <(grep -E '^(LOAD|SKIP) ' "$log")
    done < <(grep '^LISTEN ' "$slog")
    while read -r _ t why; do
        row "$scenario" "$sv" "$cl" "${t%:}" SKIP "server: $why"
    done < <(grep '^SKIP ' "$slog")
}

transport_of() {
    case "${1%%://*}" in
        coap) echo udp ;; coap+tcp) echo tcp ;; coap+sctp) echo sctp ;;
        coaps) echo dtls ;; coaps+tcp) echo tls ;; coaps+sctp) echo dtls-sctp ;;
        coaps+sctp-group) echo dtls-group-sctp ;;
        *) echo "${1%%://*}" ;;
    esac
}

# ── Build ─────────────────────────────────────────────────────────────────────

if [[ -z "${CDDLC:-}" ]]; then
    if [[ -x "$repo/target/debug/cddlc" ]]; then
        CDDLC="$repo/target/debug/cddlc"
    elif command -v cddlc >/dev/null; then
        CDDLC="$(command -v cddlc)"
    else
        say "building cddlc"
        (cd "$repo" && cargo build -q -p cddlc) || { say "can't build cddlc"; exit 1; }
        CDDLC="$repo/target/debug/cddlc"
    fi
fi
export CDDLC

ready=()
for l in "${langs[@]}"; do
    if ! declare -F "build_$l" >/dev/null; then
        say "$l: no CoAP app (have: ${all_langs[*]})"
        exit 2
    fi
    missing="$("needs_$l")"
    if [[ -n "$missing" ]]; then
        say "$l: skipped, missing: $(echo "$missing" | paste -sd, -)"
        row all "$l" "$l" all SKIP "missing $(echo "$missing" | paste -sd, -)"
        continue
    fi
    if [[ $build == 1 ]]; then
        say "$l: building"
        if ! "build_$l" >"$out/logs/build-$l.log" 2>&1; then
            say "$l: build failed (see $out/logs/build-$l.log)"
            row all "$l" "$l" all FAIL "build failed (see $out/logs/build-$l.log)"
            continue
        fi
    fi
    ready+=("$l")
done

# ── Certificates ──────────────────────────────────────────────────────────────

pki="$out/pki"
"$here/pki/make-pki.sh" "$pki" ca || { say "can't make the CA (openssl?)"; exit 1; }
"$here/pki/make-pki.sh" "$pki" node localhost 127.0.0.1 ::1
# The load test's OSCORE context (oscore.conf, beside the certificates).
"$here/pki/make-pki.sh" "$pki" oscore
# The load test's multicast group, on a port of this run's, when there's an
# interface to use (--mcast-if, CDDLC_COAP_MCAST_IF): an administratively
# scoped group, so devices on the network don't answer.
mcast_args=()
if [[ -n "$mcast_if" ]]; then
    mcast_args=(--mcast "239.255.56.83:$((20000 + RANDOM % 20000))" --mcast-if "$mcast_if")
fi
# A client the servers must turn away: it trusts the run's CA, but its own
# certificate comes from another one.
"$here/pki/make-pki.sh" "$out/pki-rogue" ca
"$here/pki/make-pki.sh" "$out/pki-rogue" node localhost 127.0.0.1 ::1
mkdir -p "$out/pki-untrusted"
cp "$pki/ca.crt" "$out/pki-untrusted/"
cp "$out/pki-rogue/localhost.pem" "$out/pki-untrusted/"

# ── Scenario 1: loopback ──────────────────────────────────────────────────────

if has "$scenarios" loopback; then
    for l in "${ready[@]}"; do
        say "loopback: $l"
        log="$out/logs/loopback-$l.log"
        "app_$l"
        timeout 600 "${APP[@]}" loopback --transports "$transports" --pki "$pki" --node localhost >"$log" 2>&1
        if grep -qE '^(PASS|FAIL|SKIP) ' "$log"; then
            record loopback "$l" "$l" "$log"
        else
            row loopback "$l" "$l" all FAIL "no result (see $log)"
        fi
    done
fi

# ── Scenario 2: another process on this machine ───────────────────────────────

if has "$scenarios" local; then
    for s in "${ready[@]}"; do
        id="local-$s"
        slog="$out/logs/$id-server.log"
        "app_$s"
        if ! start_server "$id" "$slog" "${APP[@]}" server --port 0 --transports "$transports" --pki "$pki" --node localhost; then
            say "local: $s's server didn't start (see $slog)"
            row local "$s" - all FAIL "server didn't start (see $slog)"
            stop_server "$id"
            continue
        fi
        for c in "${ready[@]}"; do
            say "local: $s server, $c client"
            "app_$c"
            clients_against local "$s" "$slog" "$c" "${APP[@]}" --pki "$pki" --node localhost
            untrusted_against local "$s" "$slog" "$c" "${APP[@]}" --pki "$out/pki-untrusted" --node localhost
        done
        stop_server "$id"
    done
fi

# ── Scenario 2b: load tests on this machine ───────────────────────────────────

if has "$scenarios" load; then
    for s in "${ready[@]}"; do
        id="load-$s"
        slog="$out/logs/$id-server.log"
        "app_$s"
        smc=()
        [[ "$(cap "$s" server multicast)" == yes ]] && smc=("${mcast_args[@]}")
        if ! start_server "$id" "$slog" "${APP[@]}" server --port 0 --transports "$transports" --pki "$pki" --node localhost "${smc[@]}"; then
            row load "$s" - all FAIL "server didn't start (see $slog)"
            stop_server "$id"
            continue
        fi
        for c in "${ready[@]}"; do
            declare -F "can_load_$c" >/dev/null || continue
            say "load: $s server, $c load test"
            "app_$c"
            load_against load "$s" "$slog" "$s" "$c" "$c" "${APP[@]}" --pki "$pki" --node localhost
        done
        stop_server "$id"
    done
fi

# ── Scenario 2c: the CoAP → S3 pipeline on this machine ───────────────────────

if has "$scenarios" s3; then
    if [[ " ${ready[*]} " != *" java "* ]]; then
        row s3 java java "s3/*" SKIP "the pipeline is in the Java app, which isn't in this run"
    elif ! command -v "${VERSITYGW:-versitygw}" >/dev/null; then
        row s3 java java "s3/*" SKIP "no versitygw (set VERSITYGW, or put it on PATH)"
    else
        say "s3: the pipeline on versitygw"
        log="$out/logs/s3.log"
        "$here/s3/local.sh" "${s3_args[@]}" -o "$out/logs/s3" >"$log" 2>&1
        if ! grep -q '^LOAD ' "$log"; then
            row s3 java java "s3/*" FAIL "no result (see $log and $out/logs/s3)"
        fi
        while read -r line; do
            printf '%s\t%s\t%s\t%s\n' s3 java java "${line#LOAD }" >>"$out/load.tsv"
            detail="$(echo "$line" | grep -oE '(rps|p50_ms|p99_ms|errors|timeouts|up_p50_ms|down_p50_ms)=[0-9.]+' | paste -sd' ' -)"
            row s3 java java "$(echo "$line" | awk '{print $2}')" \
                "$(echo "$line" | grep -q 'result=PASS' && echo PASS || echo FAIL)" "$detail"
        done < <(grep '^LOAD ' "$log")
    fi
fi

# ── Scenario 3: other machines ────────────────────────────────────────────────

read -r -a hosts <<<"$(echo "${CDDLC_TEST_HOSTS:-}" | tr ',' ' ')"
if { has "$scenarios" remote || has "$scenarios" load; } && [[ ${#hosts[@]} -eq 0 ]]; then
    has "$scenarios" remote && say "remote: skipped (CDDLC_TEST_HOSTS isn't set)"
elif has "$scenarios" remote || has "$scenarios" load; then
    remote_root="${CDDLC_TEST_REMOTE_DIR:-~/cddlc-dist-build}"
    # The host's shell expands a leading ~.
    rdir="$remote_root/coap/$run"
    for h in "${hosts[@]}"; do
        hid="$(echo "$h" | tr -c 'A-Za-z0-9._-' '_')"
        hlog="$out/logs/remote-$hid.log"
        say "remote: $h"
        # Who each end is to the other: SSH_CONNECTION is "client-ip port server-ip port".
        if ! conn="$("${ssh_cmd[@]}" "$h" 'echo $SSH_CONNECTION' 2>>"$hlog")" || [[ -z "$conn" ]]; then
            say "remote: $h: can't log in without a password (ssh -o BatchMode=yes $h true; see $hlog)"
            row remote "@$h" - all SKIP "can't log in with ssh BatchMode"
            continue
        fi
        read -r here_ip _ there_ip _ <<<"$conn"
        # The host's platform, for apps built here for it (Go).
        read -r host_os host_arch <<<"$("${ssh_cmd[@]}" "$h" 'uname -s -m' 2>>"$hlog")"
        host_goos="$(echo "${host_os:-Linux}" | tr 'A-Z' 'a-z')"
        case "${host_arch:-x86_64}" in
            x86_64|amd64) host_goarch=amd64 ;; aarch64|arm64) host_goarch=arm64 ;;
            armv7l|armv6l) host_goarch=arm ;; i?86) host_goarch=386 ;; *) host_goarch="$host_arch" ;;
        esac
        hostname_part="${h#*@}"
        here_name="here-$hid" there_name="host-$hid"
        "$here/pki/make-pki.sh" "$pki" node "$here_name" localhost 127.0.0.1 "$here_ip" "$(hostname)"
        "$here/pki/make-pki.sh" "$pki" node "$there_name" "$hostname_part" "$there_ip"

        # What the host gets: each app's bundle, its own key and certificate, and the CA's certificate.
        stage="$out/stage-$hid"
        mkdir -p "$stage/pki"
        cp "$pki/ca.crt" "$pki/$there_name.key" "$pki/$there_name.crt" "$pki/$there_name.pem" "$pki/oscore.conf" "$stage/pki/"
        remote_ready=()
        for l in "${ready[@]}"; do
            mkdir -p "$stage/$l"
            if ! "stage_$l" "$stage/$l" >>"$hlog" 2>&1; then
                say "remote: $h: can't prepare $l for it (see $hlog)"
                row remote "$l@${h#*@}" "$l" all FAIL "can't prepare the app for the host (see $hlog)"
                continue
            fi
            missing="$("${ssh_cmd[@]}" "$h" "$(remote_needs_$l)" 2>>"$hlog")"
            if [[ -n "$missing" ]]; then
                say "remote: $h: $l skipped, missing $missing"
                row remote "$l@${h#*@}" "$l" all SKIP "host is missing $missing"
            else
                remote_ready+=("$l")
            fi
        done
        if ! tar -C "$stage" -cf - . | "${ssh_cmd[@]}" "$h" "mkdir -p $rdir && tar -C $rdir -xf -" >>"$hlog" 2>&1; then
            say "remote: $h: can't copy the apps (see $hlog)"
            row remote "@$h" - all FAIL "can't copy the apps (see $hlog)"
            continue
        fi
        # Each app's own set-up on the host (Python: pip installs its libraries).
        set_up=()
        for l in "${remote_ready[@]}"; do
            if declare -F "remote_setup_$l" >/dev/null &&
                ! "${ssh_cmd[@]}" "$h" "cd $rdir/$l && $(remote_setup_$l)" >>"$hlog" 2>&1; then
                say "remote: $h: $l's set-up failed (see $hlog)"
                row remote "$l@${h#*@}" "$l" all FAIL "set-up on the host failed (see $hlog)"
            else
                set_up+=("$l")
            fi
        done
        remote_ready=("${set_up[@]}")

        for l in "${remote_ready[@]}"; do
            # The host's server, with this machine's clients.
            id="remote-$hid-$l"
            slog="$out/logs/$id-server.log"
            if start_server "$id" "$slog" "${ssh_cmd[@]}" "$h" \
                "cd $rdir/$l && exec $(remote_$l) server --host $there_ip --port 0 --transports $transports --pki ../pki --node $there_name"; then
                for c in "${ready[@]}"; do
                    "app_$c"
                    if has "$scenarios" remote; then
                        say "remote: $l server on $h, $c client here"
                        clients_against remote "$l@${h#*@}" "$slog" "$c" "${APP[@]}" --pki "$pki" --node "$here_name"
                    fi
                    if has "$scenarios" load && declare -F "can_load_$c" >/dev/null; then
                        say "load: $l server on $h, $c load test here"
                        load_against load "$l@${h#*@}" "$slog" "$l" "$c" "$c" "${APP[@]}" --pki "$pki" --node "$here_name"
                    fi
                done
            else
                say "remote: $h: $l's server didn't start (see $slog)"
                row remote "$l@${h#*@}" - all FAIL "server didn't start (see $slog)"
            fi
            stop_server "$id"
        done

        for s in "${ready[@]}"; do
            # This machine's server, with the host's clients.
            id="remote-here-$hid-$s"
            slog="$out/logs/$id-server.log"
            "app_$s"
            if ! start_server "$id" "$slog" "${APP[@]}" server --host "$here_ip" --port 0 \
                --transports "$transports" --pki "$pki" --node "$here_name"; then
                say "remote: $s's server here didn't start (see $slog)"
                row remote "$s" - all FAIL "server didn't start (see $slog)"
                stop_server "$id"
                continue
            fi
            for c in "${remote_ready[@]}"; do
                if has "$scenarios" remote; then
                    say "remote: $s server here, $c client on $h"
                    clients_against remote "$s" "$slog" "$c@${h#*@}" "${ssh_cmd[@]}" "$h" \
                        "cd $rdir/$c && exec $(remote_$c) --pki ../pki --node $there_name"
                fi
                if has "$scenarios" load && declare -F "can_load_$c" >/dev/null; then
                    say "load: $s server here, $c load test on $h"
                    load_against load "$s" "$slog" "$s" "$c@${h#*@}" "$c" "${ssh_cmd[@]}" "$h" \
                        "cd $rdir/$c && exec $(remote_$c) --pki ../pki --node $there_name"
                fi
            done
            stop_server "$id"
        done

        # Only this run's directory, which this run made.
        "${ssh_cmd[@]}" "$h" "case $rdir in */coap/$run) rm -rf $rdir ;; esac" >>"$hlog" 2>&1
    done
fi

# ── Report ────────────────────────────────────────────────────────────────────

{
    printf '%-9s %-22s %-22s %-16s %-5s %s\n' SCENARIO SERVER CLIENT TRANSPORT "" DETAIL
    while IFS=$'\t' read -r sc sv cl t st d; do
        printf '%-9s %-22s %-22s %-16s %-5s %s\n' "$sc" "$sv" "$cl" "$t" "$st" "$d"
    done <"$results"
    echo
    for st in PASS FAIL SKIP; do
        printf '%s %d  ' "$st" "$(awk -F'\t' -v s="$st" '$5 == s' "$results" | wc -l)"
    done
    echo
} | tee "$out/summary.txt"
say "results: $out/summary.txt"
! awk -F'\t' '$5 == "FAIL" { f = 1 } END { exit !f }' "$results"
