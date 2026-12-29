// The contract's transports, and the certificates for the secure ones.
#include <cstdio>
#include <unistd.h>

#include <openssl/x509.h>
#include <openssl/x509v3.h>

#include "app.hpp"

namespace app {

#define NO_SCTP "libcoap has no SCTP transport"

const std::vector<Transport> &transports() {
    static const std::vector<Transport> all = {
        {"udp", "coap", false, 0, COAP_PROTO_UDP, nullptr},
        {"tcp", "coap+tcp", false, 0, COAP_PROTO_TCP, nullptr},
        {"sctp", "coap+sctp", false, 0, COAP_PROTO_NONE, NO_SCTP},
        {"dtls", "coaps", true, 1, COAP_PROTO_DTLS, nullptr},
        {"tls", "coaps+tcp", true, 1, COAP_PROTO_TLS, nullptr},
        {"dtls-sctp", "coaps+sctp", true, 1, COAP_PROTO_NONE, NO_SCTP ", so no DTLS over SCTP (RFC 6083)"},
        {"dtls-group-sctp", "coaps+sctp-group", true, 1, COAP_PROTO_NONE,
         NO_SCTP ", no SCTP multicast and no DTLS group keys"},
    };
    return all;
}

const Transport *transport_by_id(const std::string &id) {
    for (const Transport &t : transports()) {
        if (id == t.id) return &t;
    }
    return nullptr;
}

const Transport *transport_by_scheme(const std::string &uri) {
    std::size_t end = uri.find("://");
    if (end == std::string::npos) return nullptr;
    std::string scheme = uri.substr(0, end);
    for (const Transport &t : transports()) {
        if (scheme == t.scheme) return &t;
    }
    return nullptr;
}

bool Pki::load(const char *dir, const std::string &name, Pki &out) {
    out = Pki{};
    if (!dir) return true;
    out.key = std::string(dir) + "/" + name + ".key";
    out.cert = std::string(dir) + "/" + name + ".crt";
    out.ca = std::string(dir) + "/ca.crt";
    for (const std::string *f : {&out.key, &out.cert, &out.ca}) {
        if (access(f->c_str(), R_OK) != 0) {
            std::fprintf(stderr, "coap-device: no %s (make it with pki/make-pki.sh)\n", f->c_str());
            return false;
        }
    }
    out.loaded = true;
    return true;
}

// Both ends: the peer's certificate is required, and checked against our CA.
// The strings stay this Pki's; libcoap reads them when a session starts.
static coap_dtls_pki_t common(const Pki &pki) {
    coap_dtls_pki_t setup{};
    setup.version = COAP_DTLS_PKI_SETUP_VERSION;
    setup.verify_peer_cert = 1;
    setup.check_common_ca = 1;
    setup.cert_chain_validation = 1;
    setup.cert_chain_verify_depth = 2;
    setup.pki_key.key_type = COAP_PKI_KEY_PEM;
    setup.pki_key.key.pem.public_cert = pki.cert.c_str();
    setup.pki_key.key.pem.private_key = pki.key.c_str();
    setup.pki_key.key.pem.ca_file = pki.ca.c_str();
    return setup;
}

coap_dtls_pki_t Pki::server() const {
    return common(*this);
}

// libcoap checks the chain against the CA; this checks that the server's
// certificate names the host the client asked for (a DNS name or an IP address
// in subjectAltName), as the other apps' TLS stacks do.
static int check_name(const char *, const uint8_t *der, size_t len, coap_session_t *, unsigned depth,
                      int validated, void *arg) {
    const auto *host = static_cast<const std::string *>(arg);
    if (!validated) return 0;
    if (depth > 0 || !host || host->empty()) return 1;
    const unsigned char *p = der;
    X509 *x = d2i_X509(nullptr, &p, static_cast<long>(len));
    if (!x) return 0;
    bool ok = X509_check_ip_asc(x, host->c_str(), 0) == 1 || X509_check_host(x, host->c_str(), 0, 0, nullptr) == 1;
    X509_free(x);
    if (!ok) std::fprintf(stderr, "coap-device: the server's certificate doesn't name %s\n", host->c_str());
    return ok;
}

coap_dtls_pki_t Pki::client(const std::string &host) const {
    coap_dtls_pki_t setup = common(*this);
    setup.validate_cn_call_back = check_name;
    setup.cn_call_back_arg = const_cast<std::string *>(&host);
    setup.client_sni = const_cast<char *>(host.c_str()); // ignored for an IP address
    return setup;
}

} // namespace app
