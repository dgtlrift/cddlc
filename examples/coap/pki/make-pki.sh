#!/usr/bin/env bash
# Test certificates for CoAP over DTLS and TLS with mutual authentication.
#
#   make-pki.sh DIR ca                    a CA: DIR/ca.key, DIR/ca.crt
#   make-pki.sh DIR oscore                OSCORE (RFC 8613) contexts for the load test:
#                                         DIR/oscore.conf, a master secret and salt, and
#                                         clients 1 to 64: client i's Sender ID is i, the
#                                         server's toward it is server_id_base + i
#   make-pki.sh DIR node NAME [SAN...]    a node's key and certificate, signed by DIR's CA:
#                                         DIR/NAME.key  its private key (PKCS #8, PEM)
#                                         DIR/NAME.crt  its certificate (PEM)
#                                         DIR/NAME.pem  key, certificate and CA certificate, in one file
#
# SANs are host names or IP addresses (DNS:/IP: is added for you). A node's
# certificate is for both serverAuth and clientAuth, so the same node can be a
# server and a client. Keys are EC P-256, the curve every CoAP DTLS stack has.
#
# The CA's key stays in DIR on the machine that made it. A remote node gets
# only its own NAME.key, NAME.crt and the CA's ca.crt (see run.sh).
#
# Test use only: the certificates last 7 days and the keys aren't protected.
set -euo pipefail

usage() { sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
[[ $# -ge 2 ]] || usage
dir="$1" cmd="$2"; shift 2
mkdir -p "$dir"
days=7

case "$cmd" in
ca)
    [[ -s "$dir/ca.key" && -s "$dir/ca.crt" ]] && exit 0
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$dir/ca.key" 2>/dev/null
    openssl req -x509 -new -key "$dir/ca.key" -days "$days" -sha256 \
        -subj "/CN=cddlc CoAP test CA" \
        -addext "basicConstraints=critical,CA:TRUE" \
        -addext "keyUsage=critical,keyCertSign,cRLSign" \
        -out "$dir/ca.crt"
    chmod 600 "$dir/ca.key"
    ;;
oscore)
    [[ -s "$dir/oscore.conf" ]] && exit 0
    {
        echo "# OSCORE (RFC 8613) test contexts: AES-CCM-16-64-128, HKDF-SHA-256."
        echo "# Client i (1 to clients) has Sender ID i, one byte; the server's Sender"
        echo "# ID toward client i is server_id_base + i. Every Sender ID is distinct, as"
        echo "# RFC 8613 §3.3 requires among contexts that share a master secret and salt."
        echo "master_secret=$(openssl rand -hex 16)"
        echo "master_salt=$(openssl rand -hex 8)"
        echo "server_id_base=80"
        echo "clients=64"
    } >"$dir/oscore.conf"
    chmod 600 "$dir/oscore.conf"
    ;;
node)
    [[ $# -ge 1 ]] || usage
    name="$1"; shift
    [[ -s "$dir/ca.key" ]] || { echo "make-pki: no CA in $dir (run: make-pki.sh $dir ca)" >&2; exit 1; }
    sans=()
    for s in "$name" "$@"; do
        if [[ "$s" =~ ^[0-9.]+$ || "$s" == *:* ]]; then sans+=("IP:$s"); else sans+=("DNS:$s"); fi
    done
    san="$(IFS=,; echo "${sans[*]}")"
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$dir/$name.key" 2>/dev/null
    openssl req -new -key "$dir/$name.key" -subj "/CN=$name" -out "$dir/$name.csr"
    openssl x509 -req -in "$dir/$name.csr" -CA "$dir/ca.crt" -CAkey "$dir/ca.key" -CAcreateserial \
        -days "$days" -sha256 -out "$dir/$name.crt" -extfile <(printf '%s\n' \
            "basicConstraints=critical,CA:FALSE" \
            "keyUsage=critical,digitalSignature" \
            "extendedKeyUsage=serverAuth,clientAuth" \
            "subjectAltName=$san") 2>/dev/null
    rm -f "$dir/$name.csr"
    cat "$dir/$name.key" "$dir/$name.crt" "$dir/ca.crt" >"$dir/$name.pem"
    chmod 600 "$dir/$name.key" "$dir/$name.pem"
    ;;
*) usage ;;
esac
