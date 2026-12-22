/* The contract's client requests against one server URI (coaps+tcp://host:port). */
#include <netdb.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>

#include "app.h"

#define MAX_NOTIFICATIONS 8

struct client {
    coap_context_t *ctx;
    coap_session_t *session;
    unsigned timeout_ms;
    char host[256];
    /* The request waiting for its response. */
    uint8_t token[8];
    size_t token_len;
    reply_t *reply;
    bool answered;
    bool failed;
    /* The observation: its token and the notifications so far. */
    uint8_t obs_token[8];
    size_t obs_token_len;
    reply_t *notes;
    size_t notes_count, notes_max;
    /* Or, for client_observe_start, a callback per notification. */
    void (*on_note)(void *, const reply_t *);
    void *note_arg;
    bool non;
    /* Tokens: a random base per client, and a count of requests. */
    uint64_t token_base, tokens;
};

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
}

static void reply_of(const coap_pdu_t *pdu, reply_t *r) {
    coap_pdu_code_t code = coap_pdu_get_code(pdu);
    snprintf(r->code, sizeof r->code, "%d.%02d", code >> 5, code & 0x1f);
    coap_opt_iterator_t it;
    coap_opt_t *opt = coap_check_option(pdu, COAP_OPTION_CONTENT_FORMAT, &it);
    r->format = opt ? (int)coap_decode_var_bytes(coap_opt_value(opt), coap_opt_length(opt)) : -1;
    size_t len = 0, offset = 0, total = 0;
    const uint8_t *data = NULL;
    if (!coap_get_data_large(pdu, &len, &data, &offset, &total) || len > sizeof r->payload.data) len = 0;
    memcpy(r->payload.data, data, len);
    r->payload.len = len;
}

static bool same(coap_bin_const_t t, const uint8_t *tok, size_t len) {
    return len && t.length == len && memcmp(t.s, tok, len) == 0;
}

static coap_response_t on_response(coap_session_t *session, const coap_pdu_t *sent,
                                   const coap_pdu_t *received, const coap_mid_t mid) {
    (void)sent;
    (void)mid;
    client_t *c = coap_session_get_app_data(session);
    if (!c) return COAP_RESPONSE_OK;
    coap_bin_const_t tok = coap_pdu_get_token(received);
    if (same(tok, c->obs_token, c->obs_token_len)) {
        if (c->on_note) {
            reply_t r;
            reply_of(received, &r);
            c->on_note(c->note_arg, &r);
        } else if (c->notes && c->notes_count < c->notes_max) {
            reply_of(received, &c->notes[c->notes_count++]);
        }
    } else if (same(tok, c->token, c->token_len) && c->reply) {
        reply_of(received, c->reply);
        c->answered = true;
    }
    return COAP_RESPONSE_OK;
}

static void on_nack(coap_session_t *session, const coap_pdu_t *sent, const coap_nack_reason_t reason,
                    const coap_mid_t mid) {
    (void)sent;
    (void)reason;
    (void)mid;
    client_t *c = coap_session_get_app_data(session);
    if (c) c->failed = true;
}

/* scheme://host:port, with [ipv6]. */
static bool split(const char *uri, char *host, size_t size, unsigned *port) {
    const char *p = strstr(uri, "://");
    if (!p) return false;
    p += 3;
    const char *end;
    if (*p == '[') {
        end = strchr(++p, ']');
        if (!end) return false;
    } else {
        end = strchr(p, ':');
        if (!end) end = p + strcspn(p, "/");
    }
    size_t n = (size_t)(end - p);
    if (n >= size) return false;
    memcpy(host, p, n);
    host[n] = 0;
    const char *colon = strchr(end, ':');
    *port = colon ? (unsigned)atoi(colon + 1) : 0;
    return *port != 0;
}

client_t *client_open(coap_context_t *ctx, const char *uri, const pki_t *pki,
                      unsigned timeout_ms, char *why, size_t size) {
    return client_open_oscore(ctx, uri, pki, timeout_ms, NULL, why, size);
}

client_t *client_open_oscore(coap_context_t *ctx, const char *uri, const pki_t *pki, unsigned timeout_ms,
                             coap_oscore_conf_t *oscore, char *why, size_t size) {
    const transport_t *t = transport_by_scheme(uri);
    if (!t) {
        snprintf(why, size, "unknown URI scheme in %s", uri);
        return NULL;
    }
    if (t->unsupported) {
        snprintf(why, size, "%s", t->unsupported);
        return NULL;
    }
    if (t->secure && !(pki && pki->loaded)) {
        snprintf(why, size, "%s needs certificates: --pki DIR", t->id);
        return NULL;
    }
    client_t *c = calloc(1, sizeof *c);
    c->ctx = ctx;
    FILE *rnd = fopen("/dev/urandom", "rb");
    if (!rnd || fread(&c->token_base, sizeof c->token_base, 1, rnd) != 1) {
        c->token_base = (uint64_t)(uintptr_t)c ^ (uint64_t)time(NULL) << 32;
    }
    if (rnd) fclose(rnd);
    c->timeout_ms = timeout_ms;
    unsigned port;
    bool stream = t->proto == COAP_PROTO_TCP || t->proto == COAP_PROTO_TLS;
    struct addrinfo hints = {.ai_family = AF_UNSPEC, .ai_socktype = stream ? SOCK_STREAM : SOCK_DGRAM}, *res;
    char p[16];
    if (!split(uri, c->host, sizeof c->host, &port)) {
        snprintf(why, size, "can't read host and port in %s", uri);
        free(c);
        return NULL;
    }
    snprintf(p, sizeof p, "%u", port);
    if (getaddrinfo(c->host, p, &hints, &res) != 0) {
        snprintf(why, size, "can't resolve %s", c->host);
        free(c);
        return NULL;
    }
    coap_address_t dst;
    coap_address_init(&dst);
    dst.size = res->ai_addrlen;
    memcpy(&dst.addr, res->ai_addr, res->ai_addrlen);
    freeaddrinfo(res);

    coap_register_response_handler(ctx, on_response);
    coap_register_nack_handler(ctx, on_nack);
    if (oscore && t->proto != COAP_PROTO_UDP) {
        coap_delete_oscore_conf(oscore);
        snprintf(why, size, "OSCORE over %s: the load test uses it over UDP only", t->id);
        free(c);
        return NULL;
    }
    if (oscore) {
        c->session = coap_new_client_session_oscore(ctx, NULL, &dst, t->proto, oscore);
    } else if (t->secure) {
        coap_dtls_pki_t setup;
        pki_client(pki, c->host, &setup);
        c->session = coap_new_client_session_pki(ctx, NULL, &dst, t->proto, &setup);
    } else {
        c->session = coap_new_client_session(ctx, NULL, &dst, t->proto);
    }
    if (!c->session) {
        snprintf(why, size, "can't connect to %s", uri);
        free(c);
        return NULL;
    }
    coap_session_set_app_data(c->session, c);
    return c;
}

void client_close(client_t *c) {
    if (!c) return;
    coap_session_set_app_data(c->session, NULL);
    coap_session_release(c->session);
    free(c);
}

/* Runs the event loop until done says so, or the time is up. */
static void run_until(client_t *c, unsigned ms, bool (*done)(client_t *)) {
    uint64_t until = now_ms() + ms;
    while (!done(c) && !c->failed && now_ms() < until) coap_io_process(c->ctx, 50);
}

static bool answered(client_t *c) {
    return c->answered;
}

static bool request(client_t *c, coap_pdu_code_t code, const char *path, const bytes_t *body,
                    int format, int accept, bool observe, reply_t *r) {
    coap_pdu_t *pdu = coap_new_pdu(c->non && !observe ? COAP_MESSAGE_NON : COAP_MESSAGE_CON, code, c->session);
    if (!pdu) return false;
    /* A token of our own: libcoap's (coap_session_new_token) count from 1 in
     * every session, so two clients' tokens collide, and a server that finds a response's OSCORE context
     * by token (Californium) mixed up two clients' requests. A random base
     * per client, then a count. */
    uint8_t tok[8];
    size_t tok_len = sizeof tok;
    uint64_t t = c->token_base ^ c->tokens++;
    for (int i = 0; i < 8; i++) tok[i] = (uint8_t)(t >> (56 - 8 * i));
    coap_add_token(pdu, tok_len, tok);
    uint8_t buf[4];
    /* Options in number order: Observe 6, Uri-Path 11, Content-Format 12, Accept 17. */
    if (observe) {
        coap_add_option(pdu, COAP_OPTION_OBSERVE, coap_encode_var_safe(buf, sizeof buf, COAP_OBSERVE_ESTABLISH), buf);
        memcpy(c->obs_token, tok, tok_len);
        c->obs_token_len = tok_len;
    } else {
        memcpy(c->token, tok, tok_len);
        c->token_len = tok_len;
    }
    for (const char *p = path; *p;) {
        while (*p == '/') p++;
        size_t n = strcspn(p, "/");
        if (n) coap_add_option(pdu, COAP_OPTION_URI_PATH, n, (const uint8_t *)p);
        p += n;
    }
    if (format >= 0) {
        coap_add_option(pdu, COAP_OPTION_CONTENT_FORMAT, coap_encode_var_safe(buf, sizeof buf, (unsigned)format), buf);
    }
    if (accept >= 0) {
        coap_add_option(pdu, COAP_OPTION_ACCEPT, coap_encode_var_safe(buf, sizeof buf, (unsigned)accept), buf);
    }
    /* Block-wise (Block1) when it's more than a message holds; body outlives
     * the request, which waits for its response. */
    if (body && body->len) coap_add_data_large_request(c->session, pdu, body->len, body->data, NULL, NULL);
    if (observe) return coap_send(c->session, pdu) != COAP_INVALID_MID;

    c->reply = r;
    c->answered = false;
    c->failed = false;
    if (coap_send(c->session, pdu) == COAP_INVALID_MID) return false;
    run_until(c, c->timeout_ms, answered);
    c->reply = NULL;
    c->token_len = 0;
    if (!c->answered) {
        snprintf(r->code, sizeof r->code, "%s", c->failed ? "error" : "timeout");
        r->format = -1;
        r->payload.len = 0;
    }
    return true;
}

bool client_get(client_t *c, const char *path, int accept, reply_t *r) {
    return request(c, COAP_REQUEST_CODE_GET, path, NULL, -1, accept, false, r);
}

bool client_put(client_t *c, const char *path, const bytes_t *body, int format, reply_t *r) {
    return request(c, COAP_REQUEST_CODE_PUT, path, body, format, -1, false, r);
}

bool client_post(client_t *c, const char *path, const bytes_t *body, int format, reply_t *r) {
    return request(c, COAP_REQUEST_CODE_POST, path, body, format, -1, false, r);
}

bool client_discover(client_t *c, char *links, size_t size) {
    reply_t r;
    links[0] = 0;
    if (!client_get(c, "/.well-known/core", -1, &r)) return false;
    size_t n = 0;
    for (size_t i = 0; i < r.payload.len; i++) {
        if (r.payload.data[i] != '<') continue;
        size_t j = i + 1;
        while (j < r.payload.len && r.payload.data[j] != '>') j++;
        n += (size_t)snprintf(links + n, n < size ? size - n : 0, "%s%.*s", n ? " " : "", (int)(j - i - 1),
                              (const char *)r.payload.data + i + 1);
        i = j;
    }
    return true;
}

static size_t want_notes;

static bool enough_notes(client_t *c) {
    return c->notes_count >= want_notes;
}

size_t client_observe(client_t *c, const char *path, reply_t *out, size_t count,
                      unsigned wait_ms, void (*between)(void *), void *arg) {
    c->notes = out;
    c->notes_count = 0;
    c->notes_max = count;
    c->failed = false;
    if (!request(c, COAP_REQUEST_CODE_GET, path, NULL, -1, -1, true, NULL)) return 0;
    uint64_t until = now_ms() + wait_ms;
    for (size_t have = 0; have < count;) {
        want_notes = have + 1;
        uint64_t now = now_ms();
        run_until(c, now < until ? (unsigned)(until - now) : 0, enough_notes);
        if (c->notes_count <= have) break;
        have = c->notes_count;
        if (have < count && between) between(arg);
    }
    /* Deregister (RFC 7641 §3.6), then let it go out. */
    coap_binary_t tok = {c->obs_token_len, c->obs_token};
    coap_cancel_observe(c->session, &tok, COAP_MESSAGE_CON);
    uint64_t settle = now_ms() + 100;
    while (now_ms() < settle) coap_io_process(c->ctx, 20);
    c->obs_token_len = 0;
    c->notes = NULL;
    return c->notes_count;
}

void client_set_non(client_t *c, bool non) {
    c->non = non;
}

static bool never(client_t *c) {
    (void)c;
    return false;
}

void client_poll(client_t *c, unsigned ms) {
    bool failed = c->failed;
    c->failed = false;
    run_until(c, ms, never);
    c->failed = failed;
}

bool client_observe_start(client_t *c, const char *path, void (*on)(void *, const reply_t *), void *arg) {
    c->on_note = on;
    c->note_arg = arg;
    if (request(c, COAP_REQUEST_CODE_GET, path, NULL, -1, -1, true, NULL)) return true;
    c->on_note = NULL;
    return false;
}

void client_observe_stop(client_t *c) {
    /* Deregister (RFC 7641 §3.6), then let it go out. */
    coap_binary_t tok = {c->obs_token_len, c->obs_token};
    coap_cancel_observe(c->session, &tok, COAP_MESSAGE_CON);
    client_poll(c, 100);
    c->obs_token_len = 0;
    c->on_note = NULL;
}
