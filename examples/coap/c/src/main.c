/* The contract's command line (examples/coap/README.md). */
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "app.h"

static const char USAGE[] =
    "usage:\n"
    "  coap-device server     [--host H] [--port P] [--transports LIST] [--pki DIR] [--node NAME] [--tick-ms N] [--detach]\n"
    "                         [--mcast GROUP:PORT --mcast-if IFACE]\n"
    "  coap-device client     --uri URI [--pki DIR] [--node NAME] COMMAND\n"
    "      get-readings | post-readings | get-config | put-config [FIXTURE] | observe [--count N] | discover\n"
    "  coap-device scenario   --uri URI [--pki DIR] [--node NAME]\n"
    "  coap-device loopback   [--transports LIST] [--pki DIR] [--node NAME]\n"
    "  coap-device load       --uri URI [--pki DIR] [--node NAME] [--clients N] [--seconds S] [--rate R]\n"
    "                         [--max-errors PCT] [--features LIST] [--mcast GROUP:PORT --mcast-if IFACE]\n"
    "  coap-device transports\n"
    "  coap-device capabilities\n"
    "\n"
    "LIST is a comma-separated list of udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp\n"
    "(default: all). URI schemes: coap (UDP), coap+tcp, coap+sctp, coaps (DTLS),\n"
    "coaps+tcp (TLS), coaps+sctp, coaps+sctp-group.\n"
    "--pki DIR holds DIR/NAME.key, DIR/NAME.crt and DIR/ca.crt (pki/make-pki.sh);\n"
    "NAME defaults to localhost. --port P: coap on P, coaps on P+1 (default 5683;\n"
    "0 picks free ports).\n";

static const char CAPABILITIES[] =
    "server con yes\n"
    "server non yes\n"
    "server observe yes\n"
    "server dedup no libcoap 4.3.5b runs the handler again for a duplicate CON request (RFC 7252 §4.5); fixed on develop (obgm/libcoap#1993)\n"
    "server block yes\n"
    "server multicast yes\n"
    "server oscore no libcoap's server has one Sender ID for all its recipients (coap_new_oscore_recipient); the contract gives each client its own server Sender ID (RFC 8613 §3.3)\n"
    "client con yes\n"
    "client non yes\n"
    "client observe yes\n"
    "client dedup yes\n"
    "client block yes\n"
    "client multicast yes\n"
    "client oscore yes\n";

typedef struct {
    const char *command;
    const char *host;
    int port;
    const char *transports;
    const char *pki_dir;
    const char *node;
    const char *uri;
    int count;
    unsigned tick_ms;
    unsigned timeout_ms;
    bool detach;
    const char *mcast;
    const char *mcast_if;
    const char *rest[4];
    int nrest;
    pki_t pki;
    int clients;
    double seconds, rate, max_errors;
    const char *features;
} args_t;

static int usage(const char *why) {
    if (why && *why) fprintf(stderr, "coap-device: %s\n", why);
    fputs(USAGE, stderr);
    return 2;
}

/* Options go before or after the command. */
static bool parse(int argc, char **argv, args_t *a) {
    *a = (args_t){.host = "127.0.0.1", .port = 5683, .node = "localhost", .count = 3, .timeout_ms = 10000,
                  .clients = 8, .seconds = 10, .max_errors = 1, .features = "con",
                  .transports = "udp,tcp,sctp,dtls,tls,dtls-sctp,dtls-group-sctp"};
    for (int i = 1; i < argc; i++) {
        const char *s = argv[i];
        bool has = i + 1 < argc;
        if (!strcmp(s, "--detach")) {
            a->detach = true;
        } else if (s[0] == '-' && s[1] == '-' && !has) {
            fprintf(stderr, "coap-device: %s needs a value\n", s);
            return false;
        } else if (!strcmp(s, "--mcast")) {
            a->mcast = argv[++i];
        } else if (!strcmp(s, "--mcast-if")) {
            a->mcast_if = argv[++i];
        } else if (!strcmp(s, "--host")) {
            a->host = argv[++i];
        } else if (!strcmp(s, "--port")) {
            a->port = atoi(argv[++i]);
        } else if (!strcmp(s, "--transports")) {
            a->transports = argv[++i];
        } else if (!strcmp(s, "--pki")) {
            a->pki_dir = argv[++i];
        } else if (!strcmp(s, "--node")) {
            a->node = argv[++i];
        } else if (!strcmp(s, "--uri")) {
            a->uri = argv[++i];
        } else if (!strcmp(s, "--count")) {
            a->count = atoi(argv[++i]);
        } else if (!strcmp(s, "--tick-ms")) {
            a->tick_ms = (unsigned)atoi(argv[++i]);
        } else if (!strcmp(s, "--timeout-ms")) {
            a->timeout_ms = (unsigned)atoi(argv[++i]);
        } else if (!strcmp(s, "--clients")) {
            a->clients = atoi(argv[++i]);
            if (a->clients < 1) a->clients = 1;
        } else if (!strcmp(s, "--seconds") || !strcmp(s, "--rate") || !strcmp(s, "--max-errors")) {
            char *end;
            double v = strtod(argv[++i], &end);
            if (*end || !(v >= 0) || v > 1e9) {
                fprintf(stderr, "coap-device: %s: '%s' isn't a number\n", s, argv[i]);
                return false;
            }
            *(!strcmp(s, "--seconds") ? &a->seconds : !strcmp(s, "--rate") ? &a->rate : &a->max_errors) = v;
        } else if (!strcmp(s, "--features")) {
            a->features = argv[++i];
        } else if (!a->command) {
            a->command = s;
        } else if (a->nrest < 4) {
            a->rest[a->nrest++] = s;
        }
    }
    return pki_load(a->pki_dir, a->node, &a->pki);
}

/* The transports in LIST; false on an unknown one. */
static bool transport_list(const char *list, const transport_t **out, size_t *n) {
    char buf[256];
    snprintf(buf, sizeof buf, "%s", list);
    *n = 0;
    for (char *save = NULL, *id = strtok_r(buf, ",", &save); id; id = strtok_r(NULL, ",", &save)) {
        const transport_t *t = transport_by_id(id);
        if (!t) {
            fprintf(stderr, "coap-device: unknown transport '%s'\n", id);
            return false;
        }
        out[(*n)++] = t;
    }
    return true;
}

static const char *skip_reason(const transport_t *t, const pki_t *pki) {
    if (t->unsupported) return t->unsupported;
    if (t->secure && !pki->loaded) return "no certificates (--pki DIR)";
    return NULL;
}

coap_context_t *new_context(void) {
    coap_context_t *ctx = coap_new_context(NULL);
    if (!ctx) return NULL;
    coap_context_set_block_mode(ctx, COAP_BLOCK_USE_LIBCOAP | COAP_BLOCK_SINGLE_BODY);
    /* 512-byte blocks from the start. A client may ask for smaller blocks
     * part-way through a transfer (RFC 7959 §2.4; Californium does, when a
     * 1024-byte block and its header won't fit its 1024-byte messages), but
     * libcoap 4.3.5b answers that with 4.00 "Changing blocksize during
     * request invalid". */
    coap_context_set_max_block_size(ctx, 512);
    return ctx;
}

static volatile sig_atomic_t stopping;
static void on_signal(int sig) {
    (void)sig;
    stopping = 1;
}

/* Prints LISTEN <uri> for each transport, then READY, and serves until stdin
 * closes or the process is stopped. */
static int cmd_server(args_t *a) {
    const transport_t *ts[16], *serve[16];
    size_t n, m = 0;
    if (!transport_list(a->transports, ts, &n)) return usage(NULL);
    for (size_t i = 0; i < n; i++) {
        const char *why = skip_reason(ts[i], &a->pki);
        if (why) printf("SKIP %s: %s\n", ts[i]->id, why);
        else serve[m++] = ts[i];
    }
    coap_context_t *ctx = new_context();
    char uris[16][128];
    if (a->mcast && !a->mcast_if) return usage("--mcast needs --mcast-if IFACE");
    server_t *s = server_start(ctx, a->host, a->port, serve, m, &a->pki, uris, a->tick_ms, a->mcast, a->mcast_if);
    if (!s) return 1;
    for (size_t i = 0; i < m; i++) printf("LISTEN %s\n", uris[i]);
    printf("READY\n");
    fflush(stdout);
    signal(SIGTERM, on_signal);
    signal(SIGINT, on_signal);
    while (!stopping) {
        coap_io_process(ctx, 100);
        server_poll(s);
        if (a->detach) continue;
        struct pollfd p = {.fd = 0, .events = POLLIN};
        if (poll(&p, 1, 0) > 0) {
            char buf[256];
            if (read(0, buf, sizeof buf) <= 0) break;
        }
    }
    coap_free_context(ctx);
    server_free(s);
    return 0;
}

/* A response's code, then its payload. */
static void show(const reply_t *r) {
    printf("%s\n", r->code);
    if (!r->payload.len) return;
    if (r->format == SENML_CBOR || r->format == CBOR) {
        senml_pack_t pack;
        device_config_t config;
        char why[512], h[2100];
        bool ok = r->format == SENML_CBOR ? decode_pack(&r->payload, &pack, why, sizeof why)
                                          : decode_config(&r->payload, &config, why, sizeof why);
        hex(&r->payload, h, sizeof h);
        printf(ok ? "%s\n" : "%s (%s)\n", h, why);
    } else {
        printf("%.*s\n", (int)r->payload.len, (const char *)r->payload.data);
    }
}

static int cmd_client(args_t *a) {
    if (!a->uri || !a->nrest) return usage("client needs --uri and a command");
    char why[512];
    coap_context_t *ctx = new_context();
    client_t *c = client_open(ctx, a->uri, &a->pki, a->timeout_ms, why, sizeof why);
    if (!c) {
        fprintf(stderr, "coap-device: %s\n", why);
        return 1;
    }
    const char *cmd = a->rest[0];
    reply_t r;
    bytes_t body;
    int rc = 0;
    if (!strcmp(cmd, "discover")) {
        char links[1024];
        client_discover(c, links, sizeof links);
        printf("%s\n", links);
    } else if (!strcmp(cmd, "observe")) {
        reply_t got[16];
        size_t n = client_observe(c, "/3303/0", got, a->count > 16 ? 16 : (size_t)a->count,
                                  a->timeout_ms * (unsigned)a->count, NULL, NULL);
        for (size_t i = 0; i < n; i++) show(&got[i]);
    } else {
        bool ok;
        if (!strcmp(cmd, "get-readings")) ok = client_get(c, "/3303/0", SENML_CBOR, &r);
        else if (!strcmp(cmd, "get-config")) ok = client_get(c, "/config", CBOR, &r);
        else if (!strcmp(cmd, "post-readings")) ok = fixture("readings", &body) && client_post(c, "/3303/0", &body, SENML_CBOR, &r);
        else if (!strcmp(cmd, "put-config"))
            ok = fixture(a->nrest > 1 ? a->rest[1] : "config-update", &body) && client_put(c, "/config", &body, CBOR, &r);
        else {
            client_close(c);
            coap_free_context(ctx);
            return usage("unknown client command");
        }
        if (ok) show(&r);
        rc = ok && r.code[0] == '2' ? 0 : 1;
    }
    client_close(c);
    coap_free_context(ctx);
    return rc;
}

static int cmd_scenario(args_t *a) {
    if (!a->uri) return usage("scenario needs --uri");
    const transport_t *t = transport_by_scheme(a->uri);
    if (!t) return usage("unknown URI scheme");
    const char *skip = skip_reason(t, &a->pki);
    if (skip) {
        printf("SKIP %s: %s\n", t->id, skip);
        return 0;
    }
    char why[512];
    coap_context_t *ctx = new_context();
    client_t *c = client_open(ctx, a->uri, &a->pki, a->timeout_ms, why, sizeof why);
    if (!c) {
        printf("FAIL %s discover: %s\n", t->id, why);
        coap_free_context(ctx);
        return 1;
    }
    bool ok = scenario_run(c, t->id);
    client_close(c);
    coap_free_context(ctx);
    return ok ? 0 : 1;
}

/* Its own server, on free ports, and its own client, in one libcoap context,
 * over each transport. */
static int cmd_loopback(args_t *a) {
    const transport_t *ts[16];
    size_t n;
    if (!transport_list(a->transports, ts, &n)) return usage(NULL);
    bool ok = true;
    for (size_t i = 0; i < n; i++) {
        const char *skip = skip_reason(ts[i], &a->pki);
        if (skip) {
            printf("SKIP %s: %s\n", ts[i]->id, skip);
            continue;
        }
        coap_context_t *ctx = new_context();
        char uris[1][128], why[512];
        server_t *s = server_start(ctx, "127.0.0.1", 0, &ts[i], 1, &a->pki, uris, 0, NULL, NULL);
        client_t *c = s ? client_open(ctx, uris[0], &a->pki, a->timeout_ms, why, sizeof why) : NULL;
        if (!c) {
            printf("FAIL %s discover: %s\n", ts[i]->id, s ? why : "the server didn't start");
            ok = false;
        } else {
            ok = scenario_run(c, ts[i]->id) && ok;
            client_close(c);
        }
        coap_free_context(ctx);
        server_free(s);
    }
    return ok ? 0 : 1;
}

/* The load test against one server URI: a LOAD or SKIP line per phase; exit
 * 0 when every phase passes. */
static int cmd_load(args_t *a) {
    if (!a->uri) return usage("load needs --uri");
    const transport_t *t = transport_by_scheme(a->uri);
    if (!t) return usage("unknown URI scheme");
    const char *skip = skip_reason(t, &a->pki);
    if (skip) {
        printf("SKIP %s: %s\n", t->id, skip);
        return 0;
    }
    load_args_t l = {.uri = a->uri, .pki = &a->pki, .timeout_ms = a->timeout_ms, .clients = a->clients,
                     .seconds = a->seconds, .rate = a->rate, .max_errors = a->max_errors / 100,
                     .mcast = a->mcast, .mcast_if = a->mcast_if, .pki_dir = a->pki_dir};
    char buf[256];
    snprintf(buf, sizeof buf, "%s", a->features);
    for (char *save = NULL, *f = strtok_r(buf, ", ", &save); f; f = strtok_r(NULL, ", ", &save)) {
        int i = load_feature(f);
        if (i < 0) {
            fprintf(stderr, "coap-device: unknown feature '%s' (con, non, observe, dedup, block, multicast, oscore)\n", f);
            return 2;
        }
        l.features |= 1u << i;
    }
    return load_run(&l, t) ? 0 : 1;
}

int main(int argc, char **argv) {
    args_t a;
    if (argc < 2) return usage(NULL);
    if (!parse(argc, argv, &a)) return usage(NULL);
    coap_startup();
    /* libcoap's own log: warnings, or COAP_LOG_LEVEL (0-8, 7 for debug). */
    const char *level = getenv("COAP_LOG_LEVEL");
    coap_set_log_level(level ? (coap_log_t)atoi(level) : COAP_LOG_WARN);
    coap_dtls_set_log_level(COAP_LOG_WARN);
    if (!a.command) return usage("no command");
    if (!strcmp(a.command, "transports")) {
        for (size_t i = 0; i < TRANSPORT_COUNT; i++) {
            if (TRANSPORTS[i].unsupported) printf("%s no %s\n", TRANSPORTS[i].id, TRANSPORTS[i].unsupported);
            else printf("%s yes\n", TRANSPORTS[i].id);
        }
        return 0;
    }
    if (!strcmp(a.command, "capabilities")) {
        /* What this app does beyond the scenario, as a server and as a
         * load-test client: "<role> <feature> yes" or "<role> <feature> no
         * <why>". run.sh runs a load-test phase when both sides have it. */
        fputs(CAPABILITIES, stdout);
        return 0;
    }
    if (!strcmp(a.command, "server")) return cmd_server(&a);
    if (!strcmp(a.command, "client")) return cmd_client(&a);
    if (!strcmp(a.command, "scenario")) return cmd_scenario(&a);
    if (!strcmp(a.command, "loopback")) return cmd_loopback(&a);
    if (!strcmp(a.command, "load")) return cmd_load(&a);
    return usage("unknown command");
}
