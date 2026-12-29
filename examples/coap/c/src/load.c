/* The contract's load test (../README.md, "Load test"), in phases. Each phase
 * prints one LOAD <transport>/<phase> line, or a SKIP line when it doesn't
 * apply:
 *
 *   <t>      the request mix, confirmable (over TCP and TLS, which have no
 *            message types, just the mix);
 *   non      the mix, non-confirmable (UDP, DTLS);
 *   observe  the mix, with every client also observing /3303/0, the mix's
 *            POSTs making the notifications;
 *   block    a ~4 KB pack up (Block1) and down (Block2).
 *
 *   dedup, multicast, oscore: dedup and multicast in load_phases.c, oscore
 *            here (it runs the mix).
 *
 * A phase runs when its feature is asked for (--features): run.sh asks for
 * those both this client and the server under test have.
 *
 * The client is synchronous (client.c), so each load client is a thread with
 * its own libcoap context and session. */
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "app.h"
#include "load_phases.h"

typedef enum { GET_CONFIG, PUT_CONFIG, POST_READINGS, GET_READINGS, POST_LARGE, GET_LARGE } op_t;

static const char *const OP_NAMES[] = {"GET_CONFIG", "PUT_CONFIG", "POST_READINGS",
                                       "GET_READINGS", "POST_LARGE", "GET_LARGE"};
static const op_t MIX[] = {GET_CONFIG, PUT_CONFIG, POST_READINGS, GET_READINGS};
static const op_t BLOCK[] = {POST_LARGE, GET_LARGE};
/* Tries at the block phase's setup POST, each on a new session (dgtlrift/cddlc#526). */
#define SETUP_TRIES 3

/* What one client saw. Only its thread touches it until the phase ends:
 * notifications arrive in that thread's coap_io_process. */
typedef struct {
    unsigned long requests, ok, errors, timeouts, notified;
    double *latencies; /* ms */
    size_t nlat, caplat;
    char first_error[320];
} tally_t;

static void tally_error(tally_t *t, const char *why) {
    t->errors++;
    if (!t->first_error[0]) snprintf(t->first_error, sizeof t->first_error, "%s", why);
}

typedef struct {
    const load_args_t *a;
    bytes_t config, readings, large;
} bodies_t;

typedef struct {
    const bodies_t *b;
    int index;
    const op_t *ops;
    size_t nops;
    bool non, observe;
    const oscore_conf_t *osc; /* the oscore phase: client i has Sender ID i+1 */
    pthread_barrier_t *ready, *go;
    const double *from, *until; /* set between the two barriers */
    tally_t tally;
    char setup_error[256];
} worker_t;

static double now_s(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec + (double)ts.tv_nsec / 1e9;
}

static bool send_op(client_t *c, op_t o, const bodies_t *b, reply_t *r) {
    switch (o) {
    case GET_CONFIG: return client_get(c, "/config", CBOR, r);
    case PUT_CONFIG: return client_put(c, "/config", &b->config, CBOR, r);
    case POST_READINGS: return client_post(c, "/3303/0", &b->readings, SENML_CBOR, r);
    case POST_LARGE: return client_post(c, "/3303/0", &b->large, SENML_CBOR, r);
    default: return client_get(c, "/3303/0", SENML_CBOR, r); /* GET_READINGS, GET_LARGE */
    }
}

/* True when the response is what the contract says; else why says why not. */
static bool check(op_t o, const reply_t *r, const bodies_t *b, char *why, size_t size) {
    const char *want = (o == PUT_CONFIG || o == POST_READINGS || o == POST_LARGE) ? "2.04" : "2.05";
    if (strcmp(r->code, want) != 0) {
        snprintf(why, size, "expected %s, got %s", want, r->code);
        return false;
    }
    char err[200];
    if (o == GET_CONFIG) {
        device_config_t config;
        if (!decode_config(&r->payload, &config, err, sizeof err)) {
            snprintf(why, size, "%s", err);
            return false;
        }
    } else if (o == GET_READINGS) {
        senml_pack_t pack;
        if (!decode_pack(&r->payload, &pack, err, sizeof err)) {
            snprintf(why, size, "%s", err);
            return false;
        }
    } else if (o == GET_LARGE) {
        /* Every client posts the same large pack, so that's what comes back. */
        if (r->payload.len != b->large.len || memcmp(r->payload.data, b->large.data, b->large.len) != 0) {
            snprintf(why, size, "expected the large pack (%zu bytes), got %zu bytes", b->large.len, r->payload.len);
            return false;
        }
    }
    return true;
}

/* A notification must be a 2.05 with a pack that decodes. */
static void on_note(void *arg, const reply_t *r) {
    tally_t *t = arg;
    t->notified++;
    char why[256], err[200];
    senml_pack_t pack;
    if (strcmp(r->code, "2.05") != 0) {
        snprintf(why, sizeof why, "notification: expected 2.05, got %s", r->code);
        tally_error(t, why);
    } else if (!decode_pack(&r->payload, &pack, err, sizeof err)) {
        snprintf(why, sizeof why, "notification: %s", err);
        tally_error(t, why);
    }
}

static void run_loop(worker_t *w, client_t *c) {
    const load_args_t *a = w->b->a;
    tally_t *t = &w->tally;
    /* With a rate, client i sends at start + (i + k * clients) * interval. */
    double interval = a->rate > 0 ? (double)a->clients / a->rate : 0;
    double next = *w->from + interval * w->index / a->clients;
    size_t o = (size_t)w->index % w->nops;
    reply_t r;
    char why[256], msg[300];
    for (;;) {
        double now = now_s();
        if (now >= *w->until) return;
        if (interval > 0 && now < next) {
            /* Keep the session's I/O going while waiting (notifications). */
            client_poll(c, (unsigned)((fmin(next, *w->until) - now) * 1000) + 1);
            continue;
        }
        next += interval;
        op_t which = w->ops[o];
        o = (o + 1) % w->nops;
        double t0 = now_s();
        bool sent = send_op(c, which, w->b, &r);
        double latency = (now_s() - t0) * 1000;
        t->requests++;
        if (!sent) {
            snprintf(msg, sizeof msg, "%s: can't send the request", OP_NAMES[which]);
            tally_error(t, msg);
        } else if (!strcmp(r.code, "timeout")) {
            t->timeouts++;
        } else if (!check(which, &r, w->b, why, sizeof why)) {
            snprintf(msg, sizeof msg, "%s: %s", OP_NAMES[which], why);
            tally_error(t, msg);
        } else {
            t->ok++;
            if (t->nlat == t->caplat) {
                t->caplat = t->caplat ? t->caplat * 2 : 1024;
                t->latencies = realloc(t->latencies, t->caplat * sizeof *t->latencies);
            }
            t->latencies[t->nlat++] = latency;
        }
    }
}

static void *worker(void *arg) {
    worker_t *w = arg;
    const load_args_t *a = w->b->a;
    coap_context_t *ctx = new_context();
    client_t *c = NULL;
    if (!ctx) snprintf(w->setup_error, sizeof w->setup_error, "can't make a libcoap context");
    /* Connect (and handshake) before the clock starts: a GET, untimed, and
     * confirmable whatever the phase, so a lost datagram is sent again. A
     * session that gets no answer at all is opened again, up to three times:
     * with eight handshakes at once, a DTLS server (webrtc-dtls, in the Rust
     * app) now and then drops one, and an OSCORE request retransmitted after
     * a lost datagram can be taken for a replay. A retry's OSCORE context
     * starts 5,000 sequence numbers on, past what the last one used. */
    for (int attempt = 0; ctx && attempt < 3; attempt++) {
        w->setup_error[0] = 0;
        c = w->osc ? client_open_oscore(ctx, a->uri, a->pki, a->timeout_ms,
                                        oscore_client_from(w->osc, w->index + 1, false, 5000u * (unsigned)attempt),
                                        w->setup_error, sizeof w->setup_error)
                   : client_open(ctx, a->uri, a->pki, a->timeout_ms, w->setup_error, sizeof w->setup_error);
        if (!c) continue;
        reply_t r;
        bool got = client_get(c, "/config", CBOR, &r);
        if (got && !strcmp(r.code, "2.05")) break;
        snprintf(w->setup_error, sizeof w->setup_error, "setup GET /config: %s", got ? r.code : "can't send");
        client_close(c);
        c = NULL;
    }
    if (c) {
        client_set_non(c, w->non);
        if (w->observe && !client_observe_start(c, "/3303/0", on_note, &w->tally)) {
            snprintf(w->setup_error, sizeof w->setup_error, "can't observe /3303/0");
        }
    }
    pthread_barrier_wait(w->ready);
    pthread_barrier_wait(w->go);
    if (c && !w->setup_error[0]) {
        run_loop(w, c);
        if (w->observe) {
            /* The last POSTs' notifications, then deregister. */
            client_poll(c, 300);
            client_observe_stop(c);
        }
    }
    client_close(c);
    if (ctx) coap_free_context(ctx);
    return NULL;
}

static int cmp_double(const void *x, const void *y) {
    double a = *(const double *)x, b = *(const double *)y;
    return (a > b) - (a < b);
}

static double pct(const double *sorted, size_t n, double p) {
    if (!n) return 0;
    size_t i = (size_t)ceil(p * (double)n);
    i = i ? i - 1 : 0;
    return sorted[i < n ? i : n - 1];
}

/* One phase: the clients, each sending ops in turn. Prints its line; true
 * when it passes. */
/* note, when not NULL, goes on the line and fails the phase. */
static bool mix(const bodies_t *b, const char *label, const op_t *ops, size_t nops, bool non, bool observe,
                const oscore_conf_t *osc, const char *note) {
    const load_args_t *a = b->a;
    int n = a->clients;
    worker_t *ws = calloc((size_t)n, sizeof *ws);
    pthread_t *th = calloc((size_t)n, sizeof *th);
    pthread_barrier_t ready, go;
    pthread_barrier_init(&ready, NULL, (unsigned)n + 1);
    pthread_barrier_init(&go, NULL, (unsigned)n + 1);
    double from = 0, until = 0;
    int started = 0;
    char setup_error[256] = "";
    for (int i = 0; i < n; i++) {
        ws[i] = (worker_t){.b = b, .index = i, .ops = ops, .nops = nops, .non = non, .observe = observe, .osc = osc,
                           .ready = &ready, .go = &go, .from = &from, .until = &until};
        if (pthread_create(&th[i], NULL, worker, &ws[i]) != 0) break;
        started++;
    }
    if (started < n) {
        /* Not every thread started, so the barriers would never open. */
        fprintf(stderr, "coap-device: started %d of %d client threads\n", started, n);
        exit(1);
    }
    pthread_barrier_wait(&ready);
    from = now_s();
    until = from + a->seconds;
    pthread_barrier_wait(&go);
    for (int i = 0; i < n; i++) pthread_join(th[i], NULL);
    double elapsed = fmax(1e-9, until - from);

    unsigned long requests = 0, ok = 0, errors = 0, timeouts = 0, notes = 0;
    bool every_observer_notified = true;
    size_t nall = 0;
    for (int i = 0; i < n; i++) nall += ws[i].tally.nlat;
    double *all = malloc((nall ? nall : 1) * sizeof *all);
    size_t k = 0;
    char first_error[256] = "";
    for (int i = 0; i < n; i++) {
        tally_t *t = &ws[i].tally;
        if (ws[i].setup_error[0] && !setup_error[0]) snprintf(setup_error, sizeof setup_error, "%s", ws[i].setup_error);
        requests += t->requests;
        ok += t->ok;
        errors += t->errors;
        timeouts += t->timeouts;
        notes += t->notified;
        /* The registration's response, and at least one change. */
        if (observe && t->notified < 2) every_observer_notified = false;
        memcpy(all + k, t->latencies, t->nlat * sizeof *all);
        k += t->nlat;
        if (!first_error[0] && t->first_error[0]) snprintf(first_error, sizeof first_error, "%s", t->first_error);
        free(t->latencies);
    }
    if (setup_error[0]) snprintf(first_error, sizeof first_error, "%s", setup_error);
    qsort(all, nall, sizeof *all, cmp_double);
    double error_rate = requests ? (double)(errors + timeouts) / (double)requests : 1.0;
    bool pass = requests > 0 && !setup_error[0] && error_rate <= a->max_errors && every_observer_notified;
    if (observe && !every_observer_notified && !first_error[0])
        snprintf(first_error, sizeof first_error, "an observer got no notification");

    printf("LOAD %s clients=%d seconds=%.1f requests=%lu ok=%lu errors=%lu timeouts=%lu rps=%.1f "
           "p50_ms=%.2f p90_ms=%.2f p99_ms=%.2f max_ms=%.2f",
           label, n, elapsed, requests, ok, errors, timeouts, (double)requests / elapsed, pct(all, nall, 0.50),
           pct(all, nall, 0.90), pct(all, nall, 0.99), nall ? all[nall - 1] : 0.0);
    if (observe) printf(" notifications=%lu nps=%.1f", notes, (double)notes / elapsed);
    if (first_error[0]) {
        for (char *p = first_error; *p; p++)
            if (*p == '"') *p = '\'';
        printf(" first_error=\"%s\"", first_error);
    }
    if (note) printf(" %s", note), pass = false;
    printf(" result=%s\n", pass ? "PASS" : "FAIL");
    fflush(stdout);

    free(all);
    pthread_barrier_destroy(&ready);
    pthread_barrier_destroy(&go);
    free(th);
    free(ws);
    return pass;
}

static bool has(const load_args_t *a, const char *f) {
    return a->features & (1u << load_feature(f));
}

static void skip(const char *label, const char *why) {
    printf("SKIP %s: %s\n", label, why);
    fflush(stdout);
}

/* First, a client whose key is wrong must be refused: a 4.xx, or no answer
 * (RFC 8613 §8.2: a server that can't decrypt a request "MUST stop
 * processing" it and only "MAY" answer). Then the mix, every request and
 * response protected, client i with Sender ID i+1. */
static bool oscore_phase(const bodies_t *b, const char *label, const oscore_conf_t *osc) {
    const load_args_t *a = b->a;
    /* A Sender ID of its own: a mix client's context, made in the same
     * second, would start at the same sequence number, and the server could
     * take it for a replay. */
    int bad_id = a->clients < osc->clients ? a->clients + 1 : a->clients;
    char refused[160] = "", why[256] = "";
    coap_context_t *ctx = new_context();
    client_t *c = ctx ? client_open_oscore(ctx, a->uri, a->pki, 3000, oscore_client(osc, bad_id, true), why, sizeof why)
                      : NULL;
    reply_t r = {.code = "error"};
    if (c && client_get(c, "/config", CBOR, &r) && !(r.code[0] == '4' || !strcmp(r.code, "timeout") ||
                                                     !strcmp(r.code, "error"))) {
        snprintf(refused, sizeof refused, "a request with a wrong OSCORE key got %s, not 4.xx or no answer", r.code);
    }
    client_close(c);
    if (ctx) coap_free_context(ctx);
    char note[200];
    snprintf(note, sizeof note, "oscore_error=\"%s\"", refused);
    return mix(b, label, MIX, 4, false, false, osc, refused[0] ? note : NULL);
}

bool load_run(const load_args_t *a, const transport_t *t) {
    bodies_t b = {.a = a};
    if (!fixture("config-update", &b.config) || !fixture("readings", &b.readings) ||
        !fixture("readings-large", &b.large)) {
        fprintf(stderr, "coap-device: can't read the fixtures\n");
        return false;
    }
    bool datagram = !strcmp(t->id, "udp") || !strcmp(t->id, "dtls");
    char label[64];
    /* The mix, confirmable: the baseline every server gets. */
    bool ok = mix(&b, t->id, MIX, 4, false, false, NULL, NULL);
    if (has(a, "non")) {
        snprintf(label, sizeof label, "%s/non", t->id);
        if (datagram) ok = mix(&b, label, MIX, 4, true, false, NULL, NULL) && ok;
        else skip(label, "TCP has no message types (RFC 8323)");
    }
    if (has(a, "observe")) {
        snprintf(label, sizeof label, "%s/observe", t->id);
        ok = mix(&b, label, MIX, 4, false, true, NULL, NULL) && ok;
    }
    if (has(a, "block")) {
        snprintf(label, sizeof label, "%s/block", t->id);
        /* The large pack first, so a GET before any client's POST gets it.
         * It's setup, not load: a lost exchange on a busy machine gets
         * another try, on a new session, up to SETUP_TRIES in all
         * (dgtlrift/cddlc#526). */
        char why[256] = "";
        reply_t r = {.code = "error"};
        for (int n = 0; n < SETUP_TRIES && strcmp(r.code, "2.04"); n++) {
            snprintf(r.code, sizeof r.code, "error");
            why[0] = 0;
            coap_context_t *ctx = new_context();
            client_t *c = ctx ? client_open(ctx, a->uri, a->pki, a->timeout_ms, why, sizeof why) : NULL;
            if (c) client_post(c, "/3303/0", &b.large, SENML_CBOR, &r);
            client_close(c);
            if (ctx) coap_free_context(ctx);
            if (strcmp(r.code, "2.04"))
                fprintf(stderr, "SETUP %s, try %d of %d: the large pack's POST got %s\n", label, n + 1, SETUP_TRIES,
                        why[0] ? why : r.code);
        }
        if (!strcmp(r.code, "2.04")) {
            ok = mix(&b, label, BLOCK, 2, false, false, NULL, NULL) && ok;
        } else {
            printf("LOAD %s first_error=\"the large pack's first POST (%d tries): expected 2.04, got %s\" result=FAIL\n",
                   label, SETUP_TRIES, why[0] ? why : r.code);
            fflush(stdout);
            ok = false;
        }
    }
    bool udp = !strcmp(t->id, "udp");
    if (has(a, "dedup")) {
        snprintf(label, sizeof label, "%s/dedup", t->id);
        if (udp) ok = dedup_phase(a, label, &b.readings) && ok;
        else skip(label, "the load test sends duplicates over UDP only");
    }
    if (has(a, "multicast")) {
        snprintf(label, sizeof label, "%s/multicast", t->id);
        if (!udp) skip(label, "multicast is UDP only");
        else if (!a->mcast) skip(label, "no multicast group (--mcast GROUP:PORT --mcast-if IFACE)");
        else ok = multicast_phase(a, label, a->max_errors) && ok;
    }
    if (has(a, "oscore")) {
        snprintf(label, sizeof label, "%s/oscore", t->id);
        oscore_conf_t osc;
        char why[96];
        if (!udp) {
            skip(label, "the load test uses OSCORE over UDP only");
        } else if (!oscore_conf_read(a->pki_dir, &osc)) {
            skip(label, "no oscore.conf in --pki DIR (pki/make-pki.sh DIR oscore)");
        } else if (a->clients > osc.clients) {
            snprintf(why, sizeof why, "more clients than oscore.conf's %d", osc.clients);
            skip(label, why);
        } else {
            ok = oscore_phase(&b, label, &osc) && ok;
        }
    }
    return ok;
}

static const char *const FEATURES[] = {"con", "non", "observe", "dedup", "block", "multicast", "oscore"};

int load_feature(const char *name) {
    for (int i = 0; i < 7; i++)
        if (!strcmp(name, FEATURES[i])) return i;
    return -1;
}
