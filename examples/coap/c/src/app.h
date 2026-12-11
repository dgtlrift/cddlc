/* The C CoAP reference application: libcoap, with the types and CBOR codec
 * cddlc generates from ../schema/coap-device.cddl. See README.md, and the
 * contract in ../README.md. */
#ifndef COAP_APP_H
#define COAP_APP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include <coap3/coap.h>

#include "coap-device.h"

#define SENML_CBOR 112 /* application/senml+cbor (RFC 8428) */
#define CBOR 60        /* application/cbor (RFC 8949) */
#define TEXT_PLAIN 0

/* ── Bytes ────────────────────────────────────────────────────────────────── */

typedef struct {
    uint8_t data[8192]; /* a ~4 KB pack comes block-wise (RFC 7959), whole */
    size_t len;
} bytes_t;

/* A fixture's bytes (from COAP_FIXTURES, or the schema's fixtures). */
bool fixture(const char *name, bytes_t *out);
void hex(const bytes_t *b, char *out, size_t size);

/* ── The generated codec ──────────────────────────────────────────────────── */

/* Decodes all of in, or fills why with the decoder's message (path, what was
 * expected, what was found) and returns false. The decoded values' strings
 * point into in. */
bool decode_pack(const bytes_t *in, senml_pack_t *out, char *why, size_t size);
bool decode_config(const bytes_t *in, device_config_t *out, char *why, size_t size);
bool encode_pack(const senml_pack_t *in, bytes_t *out);
bool encode_config(const device_config_t *in, bytes_t *out);

/* ── Transports ───────────────────────────────────────────────────────────── */

typedef struct {
    const char *id;
    const char *scheme;
    bool secure;
    int port_offset;
    coap_proto_t proto;
    const char *unsupported; /* why this app can't do it, or NULL */
} transport_t;

extern const transport_t TRANSPORTS[];
extern const size_t TRANSPORT_COUNT;
const transport_t *transport_by_id(const char *id);
const transport_t *transport_by_scheme(const char *uri);

/* This node's key and certificate, and the CA it trusts: DIR/NAME.key,
 * DIR/NAME.crt and DIR/ca.crt, as ../pki/make-pki.sh writes them. */
typedef struct {
    bool loaded;
    char key[512], cert[512], ca[512];
} pki_t;

bool pki_load(const char *dir, const char *name, pki_t *out);
/* A server's setup: it requires the client's certificate. */
void pki_server(const pki_t *pki, coap_dtls_pki_t *setup);
/* A client's setup: it presents its certificate and checks the server's
 * against host. */
void pki_client(const pki_t *pki, const char *host, coap_dtls_pki_t *setup);

/* ── Server ───────────────────────────────────────────────────────────────── */

typedef struct server server_t;

/* Serves the contract's resources on ctx, over each transport; uris gets one
 * URI per transport. tick_ms > 0 turns on the simulated sensor; mcast
 * (GROUP:PORT, with mcast_if) also serves that multicast group. */
server_t *server_start(coap_context_t *ctx, const char *host, int base_port,
                       const transport_t **ts, size_t count, const pki_t *pki,
                       char uris[][128], unsigned tick_ms, const char *mcast, const char *mcast_if);
/* Runs the simulated sensor when it's due; call from the event loop. */
void server_poll(server_t *s);
void server_free(server_t *s);

/* ── Client ───────────────────────────────────────────────────────────────── */

typedef struct {
    char code[16]; /* 2.05, or "timeout" */
    int format;    /* -1 when absent */
    bytes_t payload;
} reply_t;

typedef struct client client_t;

client_t *client_open(coap_context_t *ctx, const char *uri, const pki_t *pki,
                      unsigned timeout_ms, char *why, size_t size);
void client_close(client_t *c);
bool client_get(client_t *c, const char *path, int accept, reply_t *r);
bool client_put(client_t *c, const char *path, const bytes_t *body, int format, reply_t *r);
bool client_post(client_t *c, const char *path, const bytes_t *body, int format, reply_t *r);
/* The links in /.well-known/core, separated by spaces. */
bool client_discover(client_t *c, char *links, size_t size);
/* The first count notifications of path's observation, then cancels it.
 * After each notification but the last, between(arg) runs, when not NULL. */
size_t client_observe(client_t *c, const char *path, reply_t *out, size_t count,
                      unsigned wait_ms, void (*between)(void *), void *arg);

/* ── Scenario ─────────────────────────────────────────────────────────────── */

bool scenario_run(client_t *c, const char *label);

#endif
