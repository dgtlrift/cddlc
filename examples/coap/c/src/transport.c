/* The contract's transports, and the certificates for the secure ones. */
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#include <openssl/x509.h>
#include <openssl/x509v3.h>

#include "app.h"

#define NO_SCTP "libcoap has no SCTP transport"

const transport_t TRANSPORTS[] = {
    {"udp", "coap", false, 0, COAP_PROTO_UDP, NULL},
    {"tcp", "coap+tcp", false, 0, COAP_PROTO_TCP, NULL},
    {"sctp", "coap+sctp", false, 0, COAP_PROTO_NONE, NO_SCTP},
    {"dtls", "coaps", true, 1, COAP_PROTO_DTLS, NULL},
    {"tls", "coaps+tcp", true, 1, COAP_PROTO_TLS, NULL},
    {"dtls-sctp", "coaps+sctp", true, 1, COAP_PROTO_NONE, NO_SCTP ", so no DTLS over SCTP (RFC 6083)"},
    {"dtls-group-sctp", "coaps+sctp-group", true, 1, COAP_PROTO_NONE,
     NO_SCTP ", no SCTP multicast and no DTLS group keys"},
};
const size_t TRANSPORT_COUNT = sizeof TRANSPORTS / sizeof TRANSPORTS[0];

const transport_t *transport_by_id(const char *id) {
    for (size_t i = 0; i < TRANSPORT_COUNT; i++) {
        if (strcmp(TRANSPORTS[i].id, id) == 0) return &TRANSPORTS[i];
    }
    return NULL;
}

const transport_t *transport_by_scheme(const char *uri) {
    const char *end = strstr(uri, "://");
    if (!end) return NULL;
    size_t n = (size_t)(end - uri);
    for (size_t i = 0; i < TRANSPORT_COUNT; i++) {
        if (strlen(TRANSPORTS[i].scheme) == n && strncmp(TRANSPORTS[i].scheme, uri, n) == 0) {
            return &TRANSPORTS[i];
        }
    }
    return NULL;
}

bool pki_load(const char *dir, const char *name, pki_t *out) {
    memset(out, 0, sizeof *out);
    if (!dir) return true;
    snprintf(out->key, sizeof out->key, "%s/%s.key", dir, name);
    snprintf(out->cert, sizeof out->cert, "%s/%s.crt", dir, name);
    snprintf(out->ca, sizeof out->ca, "%s/ca.crt", dir);
    const char *files[] = {out->key, out->cert, out->ca};
    for (size_t i = 0; i < 3; i++) {
        if (access(files[i], R_OK) != 0) {
            fprintf(stderr, "coap-device: no %s (make it with pki/make-pki.sh)\n", files[i]);
            return false;
        }
    }
    out->loaded = true;
    return true;
}

static void pki_common(const pki_t *pki, coap_dtls_pki_t *setup) {
    memset(setup, 0, sizeof *setup);
    setup->version = COAP_DTLS_PKI_SETUP_VERSION;
    setup->verify_peer_cert = 1;      /* the peer's certificate is required and checked */
    setup->check_common_ca = 1;       /* ... against our CA */
    setup->cert_chain_validation = 1;
    setup->cert_chain_verify_depth = 2;
    setup->pki_key.key_type = COAP_PKI_KEY_PEM;
    setup->pki_key.key.pem.public_cert = pki->cert;
    setup->pki_key.key.pem.private_key = pki->key;
    setup->pki_key.key.pem.ca_file = pki->ca;
}

void pki_server(const pki_t *pki, coap_dtls_pki_t *setup) {
    pki_common(pki, setup);
}

/* libcoap checks the chain against the CA; this checks that the server's
 * certificate names the host the client asked for (a DNS name or an IP
 * address in subjectAltName), as the other apps' TLS stacks do. */
static int check_name(const char *cn, const uint8_t *der, size_t len, coap_session_t *session,
                      unsigned depth, int validated, void *arg) {
    (void)cn;
    (void)session;
    const char *host = arg;
    if (!validated) return 0;
    if (depth > 0 || !host || !*host) return 1;
    const unsigned char *p = der;
    X509 *x = d2i_X509(NULL, &p, (long)len);
    if (!x) return 0;
    int ok = X509_check_ip_asc(x, host, 0) == 1 || X509_check_host(x, host, 0, 0, NULL) == 1;
    X509_free(x);
    if (!ok) fprintf(stderr, "coap-device: the server's certificate doesn't name %s\n", host);
    return ok;
}

void pki_client(const pki_t *pki, const char *host, coap_dtls_pki_t *setup) {
    pki_common(pki, setup);
    setup->validate_cn_call_back = check_name;
    setup->cn_call_back_arg = (void *)host;
    setup->client_sni = (char *)host; /* ignored for an IP address */
}
