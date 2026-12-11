/* The contract's server: /3303/0 (SenML readings: GET, Observe, POST) and
 * /config (GET, PUT), over each transport asked for. libcoap serves
 * /.well-known/core from the resources' attributes, and handles Observe:
 * coap_resource_notify_observers() sends each observer a notification, made by
 * the GET handler. */
#include <netdb.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#include "app.h"

struct server {
    coap_resource_t *readings;
    /* The last payload each resource accepted. GET decodes it into the
     * generated types and encodes them again, so what a client reads went
     * through the codec both ways. */
    bytes_t pack;
    bytes_t config;
    unsigned tick_ms;
    uint64_t next_tick_ms;
    int64_t ticks;
    /* Requests processed (/stats): libcoap answers a duplicate without
     * calling the handler again. */
    uint64_t posts, puts;
};

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
}

static cbor_str_t str(const char *s) {
    return (cbor_str_t){s, strlen(s)};
}

/* A temperature record: {0: name, 6: time, 2: celsius}. cddlc turns
 * senml-record's optional value choice into one struct per alternative
 * (senml_record_alt1_t has no value, alt2 a numeric value, ...), and the tag
 * says which. A `number` member is {kind, as}: kind 0 an int64_t, 1 a double. */
static senml_record_t temperature(const char *name, double celsius, int64_t time) {
    senml_record_t r = {.tag = SENML_RECORD_ALT2};
    r.value.alt2.name = str(name);
    r.value.alt2.name_present = true;
    r.value.alt2.time.kind = 0;
    r.value.alt2.time.as.alt0 = time;
    r.value.alt2.time_present = true;
    r.value.alt2.value.kind = 1;
    r.value.alt2.value.as.alt1 = celsius;
    return r;
}

static void initial_pack(bytes_t *out) {
    senml_pack_t p = {.count = 1};
    p.items[0] = temperature("temp", 21.0, 0);
    p.items[0].value.alt2.base_name = str("urn:dev:ow:10e2073a01080063:");
    p.items[0].value.alt2.base_name_present = true;
    p.items[0].value.alt2.base_unit = str("Cel");
    p.items[0].value.alt2.base_unit_present = true;
    encode_pack(&p, out);
}

/* ── Request handling ──────────────────────────────────────────────────────── */

static int option_uint(const coap_pdu_t *pdu, coap_option_num_t num) {
    coap_opt_iterator_t it;
    coap_opt_t *opt = coap_check_option(pdu, num, &it);
    if (!opt) return -1;
    return (int)coap_decode_var_bytes(coap_opt_value(opt), coap_opt_length(opt));
}

static void respond(coap_pdu_t *resp, coap_pdu_code_t code, int format, const uint8_t *data, size_t len) {
    coap_pdu_set_code(resp, code);
    if (format >= 0) {
        uint8_t buf[4];
        coap_add_option(resp, COAP_OPTION_CONTENT_FORMAT, coap_encode_var_safe(buf, sizeof buf, (unsigned)format), buf);
    }
    if (len) coap_add_data(resp, len, data);
}

static void release(coap_session_t *session, void *data) {
    (void)session;
    free(data);
}

/* A 2.05 with a body that may need several messages: libcoap sends it
 * block-wise (Block2) and frees the copy when it's done. */
static void respond_body(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                         const coap_string_t *query, coap_pdu_t *resp, int format, const bytes_t *b) {
    uint8_t *copy = malloc(b->len ? b->len : 1);
    memcpy(copy, b->data, b->len);
    coap_pdu_set_code(resp, COAP_RESPONSE_CODE_CONTENT);
    coap_add_data_large_response(r, session, req, resp, query, (uint16_t)format, -1, 0, b->len, copy, release, copy);
}

/* 4.06 when the client accepts only a format this resource doesn't serve. */
static bool acceptable(const coap_pdu_t *req, coap_pdu_t *resp, int format) {
    int accept = option_uint(req, COAP_OPTION_ACCEPT);
    if (accept >= 0 && accept != format) {
        respond(resp, COAP_RESPONSE_CODE_NOT_ACCEPTABLE, -1, NULL, 0);
        return false;
    }
    return true;
}

/* 4.15 when the payload isn't in this resource's format. */
static bool supported(const coap_pdu_t *req, coap_pdu_t *resp, int format) {
    if (option_uint(req, COAP_OPTION_CONTENT_FORMAT) != format) {
        respond(resp, COAP_RESPONSE_CODE_UNSUPPORTED_CONTENT_FORMAT, -1, NULL, 0);
        return false;
    }
    return true;
}

/* 4.00 with the decoder's message: the generated decode functions fail for
 * bytes that don't decode and for a value that breaks a constraint. */
static void bad_request(coap_pdu_t *resp, const char *why) {
    respond(resp, COAP_RESPONSE_CODE_BAD_REQUEST, TEXT_PLAIN, (const uint8_t *)why, strlen(why));
}

/* The whole body: libcoap puts a block-wise one back together
 * (COAP_BLOCK_SINGLE_BODY) before it calls the handler. */
static bool payload(const coap_pdu_t *req, bytes_t *out) {
    size_t len = 0, offset = 0, total = 0;
    const uint8_t *data = NULL;
    if (!coap_get_data_large(req, &len, &data, &offset, &total)) len = 0;
    if (len > sizeof out->data) return false;
    memcpy(out->data, data, len);
    out->len = len;
    return true;
}

static void get_readings(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                         const coap_string_t *query, coap_pdu_t *resp) {
    server_t *s = coap_resource_get_userdata(r);
    if (!acceptable(req, resp, SENML_CBOR)) return;
    senml_pack_t pack;
    bytes_t out;
    char why[512];
    if (!decode_pack(&s->pack, &pack, why, sizeof why) || !encode_pack(&pack, &out)) {
        respond(resp, COAP_RESPONSE_CODE_INTERNAL_ERROR, TEXT_PLAIN, (const uint8_t *)why, strlen(why));
        return;
    }
    respond_body(r, session, req, query, resp, SENML_CBOR, &out);
}

static void post_readings(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                          const coap_string_t *query, coap_pdu_t *resp) {
    (void)session;
    (void)query;
    server_t *s = coap_resource_get_userdata(r);
    if (!supported(req, resp, SENML_CBOR)) return;
    bytes_t in;
    senml_pack_t pack;
    char why[512];
    if (!payload(req, &in)) {
        bad_request(resp, "$: too large");
        return;
    }
    if (!decode_pack(&in, &pack, why, sizeof why)) {
        bad_request(resp, why);
        return;
    }
    s->pack = in;
    s->posts++;
    respond(resp, COAP_RESPONSE_CODE_CHANGED, -1, NULL, 0);
    coap_resource_notify_observers(r, NULL);
}

static void get_config(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                       const coap_string_t *query, coap_pdu_t *resp) {
    server_t *s = coap_resource_get_userdata(r);
    if (!acceptable(req, resp, CBOR)) return;
    device_config_t config;
    bytes_t out;
    char why[512];
    if (!decode_config(&s->config, &config, why, sizeof why) || !encode_config(&config, &out)) {
        respond(resp, COAP_RESPONSE_CODE_INTERNAL_ERROR, TEXT_PLAIN, (const uint8_t *)why, strlen(why));
        return;
    }
    respond_body(r, session, req, query, resp, CBOR, &out);
}

static void put_config(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                       const coap_string_t *query, coap_pdu_t *resp) {
    (void)session;
    (void)query;
    server_t *s = coap_resource_get_userdata(r);
    if (!supported(req, resp, CBOR)) return;
    bytes_t in;
    device_config_t config;
    char why[512];
    if (!payload(req, &in)) {
        bad_request(resp, "$: too large");
        return;
    }
    /* decode checks every constraint (interval .le 3600): a bad value never
     * reaches the device's state. */
    if (!decode_config(&in, &config, why, sizeof why)) {
        bad_request(resp, why);
        return;
    }
    s->config = in;
    s->puts++;
    respond(resp, COAP_RESPONSE_CODE_CHANGED, -1, NULL, 0);
}

/* /stats: a device-stats map, for the load test's duplicate check. */
static void get_stats(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                      const coap_string_t *query, coap_pdu_t *resp) {
    server_t *s = coap_resource_get_userdata(r);
    if (!acceptable(req, resp, CBOR)) return;
    device_stats_t stats = {.posts = s->posts, .puts = s->puts};
    bytes_t out;
    nanocbor_encoder_t enc;
    nanocbor_encoder_init(&enc, out.data, sizeof out.data);
    coap_device_device_stats_encode(&enc, &stats);
    out.len = nanocbor_encoded_len(&enc);
    respond_body(r, session, req, query, resp, CBOR, &out);
}

/* ── Start-up ──────────────────────────────────────────────────────────────── */

static bool resolve(const char *host, uint16_t port, int socktype, coap_address_t *out) {
    struct addrinfo hints = {.ai_family = AF_UNSPEC, .ai_socktype = socktype}, *res;
    char p[8];
    snprintf(p, sizeof p, "%u", port);
    if (getaddrinfo(host, p, &hints, &res) != 0) return false;
    coap_address_init(out);
    out->size = res->ai_addrlen;
    memcpy(&out->addr, res->ai_addr, res->ai_addrlen);
    freeaddrinfo(res);
    return true;
}

/* A port the system says is free: libcoap doesn't report the one it bound
 * for port 0. (A small race; fine for tests.) */
static uint16_t free_port(const char *host, bool stream) {
    coap_address_t a;
    if (!resolve(host, 0, stream ? SOCK_STREAM : SOCK_DGRAM, &a)) return 0;
    int fd = socket(a.addr.sa.sa_family, stream ? SOCK_STREAM : SOCK_DGRAM, 0);
    if (fd < 0) return 0;
    uint16_t port = 0;
    if (bind(fd, &a.addr.sa, a.size) == 0) {
        coap_address_t b;
        coap_address_init(&b);
        if (getsockname(fd, &b.addr.sa, &b.size) == 0) port = coap_address_get_port(&b);
    }
    close(fd);
    return port;
}

server_t *server_start(coap_context_t *ctx, const char *host, int base_port,
                       const transport_t **ts, size_t count, const pki_t *pki,
                       char uris[][128], unsigned tick_ms, const char *mcast, const char *mcast_if) {
    server_t *s = calloc(1, sizeof *s);
    initial_pack(&s->pack);
    if (!fixture("config-default", &s->config)) {
        free(s);
        return NULL;
    }
    s->tick_ms = tick_ms;
    s->next_tick_ms = now_ms() + tick_ms;

    /* COAP_RESOURCE_FLAGS_HAS_MCAST_SUPPORT: libcoap answers a request sent
     * to a multicast group only for resources that say they take one. */
    int flags = mcast ? COAP_RESOURCE_FLAGS_HAS_MCAST_SUPPORT : 0;
    s->readings = coap_resource_init(coap_make_str_const("3303/0"), flags);
    coap_resource_set_userdata(s->readings, s);
    coap_register_request_handler(s->readings, COAP_REQUEST_GET, get_readings);
    coap_register_request_handler(s->readings, COAP_REQUEST_POST, post_readings);
    coap_resource_set_get_observable(s->readings, 1);
    coap_add_attr(s->readings, coap_make_str_const("ct"), coap_make_str_const("112"), 0);
    coap_add_attr(s->readings, coap_make_str_const("title"), coap_make_str_const("\"Temperature\""), 0);
    coap_add_resource(ctx, s->readings);

    coap_resource_t *config = coap_resource_init(coap_make_str_const("config"), flags);
    coap_resource_set_userdata(config, s);
    coap_register_request_handler(config, COAP_REQUEST_GET, get_config);
    coap_register_request_handler(config, COAP_REQUEST_PUT, put_config);
    coap_add_attr(config, coap_make_str_const("ct"), coap_make_str_const("60"), 0);
    coap_add_attr(config, coap_make_str_const("title"), coap_make_str_const("\"Device configuration\""), 0);
    coap_add_resource(ctx, config);

    coap_resource_t *stats = coap_resource_init(coap_make_str_const("stats"), flags);
    coap_resource_set_userdata(stats, s);
    coap_register_request_handler(stats, COAP_REQUEST_GET, get_stats);
    coap_add_attr(stats, coap_make_str_const("ct"), coap_make_str_const("60"), 0);
    coap_add_attr(stats, coap_make_str_const("title"), coap_make_str_const("\"Requests processed\""), 0);
    coap_add_resource(ctx, stats);

    if (pki && pki->loaded) {
        coap_dtls_pki_t setup;
        pki_server(pki, &setup);
        if (!coap_context_set_pki(ctx, &setup)) {
            fprintf(stderr, "coap-device: can't load %s\n", pki->cert);
            return NULL;
        }
    }
    for (size_t i = 0; i < count; i++) {
        const transport_t *t = ts[i];
        bool stream = t->proto == COAP_PROTO_TCP || t->proto == COAP_PROTO_TLS;
        uint16_t port = base_port ? (uint16_t)(base_port + t->port_offset) : free_port(host, stream);
        coap_address_t addr;
        if (!port || !resolve(host, port, stream ? SOCK_STREAM : SOCK_DGRAM, &addr) ||
            !coap_new_endpoint(ctx, &addr, t->proto)) {
            fprintf(stderr, "coap-device: can't listen on %s:%u over %s\n", host, port, t->id);
            return NULL;
        }
        snprintf(uris[i], 128, strchr(host, ':') ? "%s://[%s]:%u" : "%s://%s:%u", t->scheme, host, port);
    }
    if (mcast) {
        /* The group (GROUP:PORT, --mcast): an endpoint on every address and
         * the group's port, joined to the group on --mcast-if. Answers go out
         * from the server's address (RFC 7252 §8.2). */
        char group[64];
        const char *colon = strrchr(mcast, ':');
        coap_address_t any;
        if (!colon || (size_t)(colon - mcast) >= sizeof group) {
            fprintf(stderr, "coap-device: --mcast GROUP:PORT, got %s\n", mcast);
            return NULL;
        }
        memcpy(group, mcast, (size_t)(colon - mcast));
        group[colon - mcast] = 0;
        if (!resolve("0.0.0.0", (uint16_t)atoi(colon + 1), SOCK_DGRAM, &any) ||
            !coap_new_endpoint(ctx, &any, COAP_PROTO_UDP) ||
            coap_join_mcast_group_intf(ctx, group, mcast_if) != 0) {
            fprintf(stderr, "coap-device: can't serve multicast group %s on %s\n", mcast, mcast_if ? mcast_if : "?");
            return NULL;
        }
    }
    return s;
}

/* The simulated sensor (--tick-ms): a new reading every tick, notified to
 * observers. Off by default, so nothing but a client changes the readings. A
 * real device reads its sensor here, or wherever a new value arrives. */
void server_poll(server_t *s) {
    if (!s || !s->tick_ms || now_ms() < s->next_tick_ms) return;
    s->next_tick_ms += s->tick_ms;
    s->ticks++;
    senml_pack_t p = {.count = 1};
    p.items[0] = temperature("temp", 21.0 + (double)(s->ticks % 8) * 0.25, s->ticks);
    encode_pack(&p, &s->pack);
    coap_resource_notify_observers(s->readings, NULL);
}

void server_free(server_t *s) {
    free(s);
}
