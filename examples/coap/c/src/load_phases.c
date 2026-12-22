/* The load test's phases beyond the mix (load.c): dedup and multicast, as the
 * Java app's (../java/src/main/java/example/coap/LoadTest.java), and the
 * OSCORE contexts for the oscore phase.
 *
 * dedup and multicast send their own datagrams from a plain socket: libcoap
 * gives each message of a session a fresh Message ID and sends one copy. A
 * small encoder and decoder below cover what they send and read. */
#include <arpa/inet.h>
#include <errno.h>
#include <ifaddrs.h>
#include <math.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#include "app.h"
#include "load_phases.h"

static double now_s(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec + (double)ts.tv_nsec / 1e9;
}

static void quote(char *s) {
    for (; *s; s++)
        if (*s == '"') *s = '\'';
}

/* ── A datagram (RFC 7252 §3) ─────────────────────────────────────────────── */

typedef struct {
    uint8_t type, code;
    uint16_t mid;
    uint8_t token[8];
    size_t token_len;
    const uint8_t *payload;
    size_t payload_len;
} msg_t;

static size_t put_option(uint8_t *out, unsigned delta, const uint8_t *v, size_t len) {
    /* Delta and length each under 13 here, but for the nibble encoding. */
    size_t n = 0;
    uint8_t d = delta < 13 ? (uint8_t)delta : 13, l = len < 13 ? (uint8_t)len : 13;
    out[n++] = (uint8_t)(d << 4 | l);
    if (d == 13) out[n++] = (uint8_t)(delta - 13);
    if (l == 13) out[n++] = (uint8_t)(len - 13);
    memcpy(out + n, v, len);
    return n + len;
}

/* A request: Uri-Path (11) segments, then Content-Format (12) or Accept (17)
 * when not negative, then the payload. */
static size_t encode_request(uint8_t *out, uint8_t type, uint8_t code, uint16_t mid, const uint8_t *token,
                             size_t token_len, const char *path, int format, int accept, const bytes_t *body) {
    size_t n = 0;
    out[n++] = (uint8_t)(0x40 | type << 4 | token_len);
    out[n++] = code;
    out[n++] = (uint8_t)(mid >> 8);
    out[n++] = (uint8_t)mid;
    memcpy(out + n, token, token_len);
    n += token_len;
    unsigned last = 0;
    for (const char *p = path; *p;) {
        while (*p == '/') p++;
        size_t len = strcspn(p, "/");
        if (len) {
            n += put_option(out + n, 11 - last, (const uint8_t *)p, len);
            last = 11;
        }
        p += len;
    }
    uint8_t v = 0;
    if (format >= 0) {
        v = (uint8_t)format;
        n += put_option(out + n, 12 - last, &v, v ? 1 : 0);
        last = 12;
    }
    if (accept >= 0) {
        v = (uint8_t)accept;
        n += put_option(out + n, 17 - last, &v, v ? 1 : 0);
    }
    if (body && body->len) {
        out[n++] = 0xff;
        memcpy(out + n, body->data, body->len);
        n += body->len;
    }
    return n;
}

/* The header, token and payload of a datagram; false when it isn't CoAP. */
static bool decode(const uint8_t *in, size_t len, msg_t *m) {
    if (len < 4 || in[0] >> 6 != 1) return false;
    m->type = (uint8_t)(in[0] >> 4 & 3);
    m->token_len = in[0] & 0xf;
    m->code = in[1];
    m->mid = (uint16_t)(in[2] << 8 | in[3]);
    if (m->token_len > 8 || 4 + m->token_len > len) return false;
    memcpy(m->token, in + 4, m->token_len);
    size_t at = 4 + m->token_len;
    m->payload = NULL;
    m->payload_len = 0;
    while (at < len) {
        if (in[at] == 0xff) {
            m->payload = in + at + 1;
            m->payload_len = len - at - 1;
            return true;
        }
        unsigned d = in[at] >> 4, l = in[at] & 0xf;
        at++;
        if (d == 15 || l == 15) return false;
        if (d == 13) at += 1;
        else if (d == 14) at += 2;
        if (l == 13) l = 13 + (at < len ? in[at] : 0), at += 1;
        else if (l == 14) l = 269 + (at + 1 < len ? (unsigned)(in[at] << 8 | in[at + 1]) : 0), at += 2;
        at += l;
    }
    return at == len;
}

static void dotted(uint8_t code, char *out, size_t size) {
    snprintf(out, size, "%d.%02d", code >> 5, code & 0x1f);
}

static void random_bytes(uint8_t *b, size_t n) {
    FILE *f = fopen("/dev/urandom", "rb");
    if (!f || fread(b, 1, n, f) != n) {
        for (size_t i = 0; i < n; i++) b[i] = (uint8_t)rand();
    }
    if (f) fclose(f);
}

/* ── /stats ───────────────────────────────────────────────────────────────── */

static bool posts(const load_args_t *a, uint64_t *out, char *why, size_t size) {
    coap_context_t *ctx = new_context();
    client_t *c = ctx ? client_open(ctx, a->uri, a->pki, a->timeout_ms, why, size) : NULL;
    reply_t r = {.code = "error"};
    bool ok = false;
    if (c && client_get(c, "/stats", CBOR, &r)) {
        device_stats_t s;
        char err[200];
        if (strcmp(r.code, "2.05") != 0) snprintf(why, size, "GET /stats: %s", r.code);
        else if (!decode_stats(&r.payload, &s, err, sizeof err)) snprintf(why, size, "GET /stats: %s", err);
        else *out = s.posts, ok = true;
    }
    client_close(c);
    if (ctx) coap_free_context(ctx);
    return ok;
}

/* scheme://host:port into a socket address. */
static bool address(const char *uri, struct sockaddr_storage *to, socklen_t *len) {
    const char *p = strstr(uri, "://");
    if (!p) return false;
    p += 3;
    char host[256];
    const char *colon = strrchr(p, ':');
    if (!colon || (size_t)(colon - p) >= sizeof host) return false;
    memcpy(host, p, (size_t)(colon - p));
    host[colon - p] = 0;
    if (host[0] == '[') memmove(host, host + 1, strlen(host)), host[strcspn(host, "]")] = 0;
    struct addrinfo hints = {.ai_family = AF_UNSPEC, .ai_socktype = SOCK_DGRAM}, *res;
    char port[16];
    snprintf(port, sizeof port, "%d", atoi(colon + 1));
    if (getaddrinfo(host, port, &hints, &res) != 0) return false;
    memcpy(to, res->ai_addr, res->ai_addrlen);
    *len = res->ai_addrlen;
    freeaddrinfo(res);
    return true;
}

static void set_timeout(int fd, double s) {
    struct timeval tv = {(time_t)s, (suseconds_t)((s - floor(s)) * 1e6)};
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
}

/* ── dedup ────────────────────────────────────────────────────────────────── */

/* The dedup phase's socket, on a random port from 20000 to 32767: outside the
 * ephemeral ports (Linux 32768 to 60999, macOS from 49152), so no earlier
 * client of this run can have just used it. A server keeps each exchange by
 * address and Message ID for EXCHANGE_LIFETIME (247 s); a reused port whose
 * Message IDs it has seen gets the old answers, and the POSTs aren't
 * processed. */
static int dedup_socket(int family) {
    for (int i = 0; i < 50; i++) {
        int fd = socket(family, SOCK_DGRAM, 0);
        if (fd < 0) return -1;
        uint16_t r;
        random_bytes((uint8_t *)&r, sizeof r);
        uint16_t port = (uint16_t)(20000 + r % 12768);
        struct sockaddr_storage local = {0};
        socklen_t len;
        if (family == AF_INET6) {
            struct sockaddr_in6 *a6 = (struct sockaddr_in6 *)&local;
            a6->sin6_family = AF_INET6, a6->sin6_port = htons(port), len = sizeof *a6;
        } else {
            struct sockaddr_in *a4 = (struct sockaddr_in *)&local;
            a4->sin_family = AF_INET, a4->sin_port = htons(port), len = sizeof *a4;
        }
        if (bind(fd, (struct sockaddr *)&local, len) == 0) return fd;
        close(fd);
    }
    return -1;
}

/* Confirmable POSTs, each datagram sent twice, as a network that duplicates
 * would. The server must process each once (RFC 7252 §4.5) and answer both
 * copies (or the first, if the copy came while it was busy). */
bool dedup_phase(const load_args_t *a, const char *label, const bytes_t *readings) {
    unsigned long pairs = (unsigned long)fmax(20, fmin(500, a->seconds * 20));
    char why[300] = "", first_error[300] = "";
    uint64_t before = 0, after = 0;
    struct sockaddr_storage to;
    socklen_t to_len;
    int fd = -1;
    if (!posts(a, &before, why, sizeof why) || !address(a->uri, &to, &to_len) ||
        (fd = dedup_socket(to.ss_family)) < 0 || connect(fd, (struct sockaddr *)&to, to_len) != 0) {
        if (!why[0]) snprintf(why, sizeof why, "can't reach %s: %s", a->uri, strerror(errno));
        quote(why);
        printf("LOAD %s first_error=\"%s\" result=FAIL\n", label, why);
        if (fd >= 0) close(fd);
        return false;
    }
    double wait = fmin(a->timeout_ms / 1000.0, 2.0);
    unsigned long answered = 0, both = 0, identical = 0;
    uint16_t mid;
    random_bytes((uint8_t *)&mid, sizeof mid);
    double t0 = now_s();
    uint8_t dgram[2048], buf[2048], got[2][2048];
    size_t got_len[2];
    for (unsigned long i = 0; i < pairs; i++) {
        mid++;
        uint8_t token[4];
        random_bytes(token, sizeof token);
        size_t n = encode_request(dgram, 0 /* CON */, COAP_REQUEST_CODE_POST, mid, token, sizeof token, "/3303/0",
                                  SENML_CBOR, -1, readings);
        (void)!send(fd, dgram, n, 0);
        (void)!send(fd, dgram, n, 0);
        size_t have = 0;
        set_timeout(fd, wait);
        while (have < 2) {
            ssize_t r = recv(fd, buf, sizeof buf, 0);
            if (r <= 0) break;
            /* A server may answer the copy too (with the same ACK) or not, if
             * it came while the first was being processed: either is right
             * (RFC 7252 §4.5), so don't wait long for it. */
            set_timeout(fd, 0.1);
            msg_t m;
            if (!decode(buf, (size_t)r, &m) || m.mid != mid) continue;
            if (m.code != COAP_RESPONSE_CODE(204)) {
                char code[16];
                dotted(m.code, code, sizeof code);
                if (!first_error[0]) snprintf(first_error, sizeof first_error, "expected 2.04, got %s", code);
                continue;
            }
            memcpy(got[have], buf, (size_t)r);
            got_len[have++] = (size_t)r;
        }
        if (have) answered++;
        if (have == 2) {
            both++;
            if (got_len[0] == got_len[1] && memcmp(got[0], got[1], got_len[0]) == 0) identical++;
        }
    }
    close(fd);
    double elapsed = now_s() - t0;
    bool stats = posts(a, &after, why, sizeof why);
    unsigned long processed = stats ? (unsigned long)(after - before) : 0;
    unsigned long errors =
        (processed > pairs ? processed - pairs : pairs - processed) + (pairs - answered) + (stats ? 0 : 1);
    if (!stats && !first_error[0]) snprintf(first_error, sizeof first_error, "%s", why);
    if (processed != pairs && !first_error[0])
        snprintf(first_error, sizeof first_error, "the server processed %lu POSTs for %lu (each sent twice)",
                 processed, pairs);
    printf("LOAD %s duplicates=%lu processed=%lu answered=%lu answered_twice=%lu identical=%lu errors=%lu "
           "seconds=%.1f",
           label, pairs, processed, answered, both, identical, errors, elapsed);
    if (first_error[0]) quote(first_error), printf(" first_error=\"%s\"", first_error);
    printf(" result=%s\n", errors == 0 ? "PASS" : "FAIL");
    fflush(stdout);
    return errors == 0;
}

/* ── multicast ────────────────────────────────────────────────────────────── */

static bool iface_v4(const char *name, struct in_addr *out) {
    struct ifaddrs *list, *i;
    if (getifaddrs(&list) != 0) return false;
    bool found = false;
    for (i = list; i && !found; i = i->ifa_next) {
        if (i->ifa_addr && i->ifa_addr->sa_family == AF_INET && strcmp(i->ifa_name, name) == 0) {
            *out = ((struct sockaddr_in *)i->ifa_addr)->sin_addr;
            found = true;
        }
    }
    freeifaddrs(list);
    return found;
}

#define MAX_MCAST 4096

/* Non-confirmable GET /config to the group, 50 a second (a modest pace,
 * whatever --rate says: multicast reaches every host on the link), then the
 * servers' leisure. Each must be answered by a response that decodes. */
bool multicast_phase(const load_args_t *a, const char *label, double max_error_rate) {
    const double pace = 50;
    char why[300] = "", first_error[300] = "";
    char group[128];
    snprintf(group, sizeof group, "%s", a->mcast);
    char *colon = strrchr(group, ':');
    struct sockaddr_in to = {.sin_family = AF_INET};
    int fd = -1;
    if (!colon || inet_pton(AF_INET, (*colon = 0, group), &to.sin_addr) != 1) {
        snprintf(why, sizeof why, "--mcast %s: not GROUP:PORT", a->mcast);
    } else if ((fd = socket(AF_INET, SOCK_DGRAM, 0)) < 0) {
        snprintf(why, sizeof why, "socket: %s", strerror(errno));
    } else {
        to.sin_port = htons((uint16_t)atoi(colon + 1));
        unsigned char ttl = 1;
        setsockopt(fd, IPPROTO_IP, IP_MULTICAST_TTL, &ttl, sizeof ttl);
        struct in_addr ifa;
        if (a->mcast_if && !iface_v4(a->mcast_if, &ifa))
            snprintf(why, sizeof why, "no IPv4 address on %s", a->mcast_if);
        else if (a->mcast_if && setsockopt(fd, IPPROTO_IP, IP_MULTICAST_IF, &ifa, sizeof ifa) != 0)
            snprintf(why, sizeof why, "IP_MULTICAST_IF %s: %s", a->mcast_if, strerror(errno));
    }
    if (why[0]) {
        quote(why);
        printf("LOAD %s group=%s first_error=\"%s\" result=FAIL\n", label, a->mcast, why);
        fflush(stdout);
        if (fd >= 0) close(fd);
        return false;
    }
    static uint8_t tokens[MAX_MCAST][6];
    static unsigned long answers[MAX_MCAST];
    unsigned long requests = 0, responses = 0, errors = 0;
    memset(answers, 0, sizeof answers);
    uint16_t mid;
    random_bytes((uint8_t *)&mid, sizeof mid);
    uint8_t dgram[512], buf[2048];
    double end = now_s() + a->seconds, next = now_s(), until = 0;
    for (;;) {
        double now = now_s();
        if (now < end && now >= next && requests < MAX_MCAST) {
            random_bytes(tokens[requests], 6);
            size_t n = encode_request(dgram, 1 /* NON */, COAP_REQUEST_CODE_GET, ++mid, tokens[requests], 6,
                                      "/config", -1, CBOR, NULL);
            if (sendto(fd, dgram, n, 0, (struct sockaddr *)&to, sizeof to) < 0 && !first_error[0])
                snprintf(first_error, sizeof first_error, "sendto: %s", strerror(errno));
            requests++;
            next += 1 / pace;
            continue;
        }
        if (now >= end && !until) {
            /* A server waits a random leisure, up to 5 s by default, before
             * it answers a multicast request (RFC 7252 §8.2). */
            until = now + 5.5;
        }
        if (until && now >= until) break;
        set_timeout(fd, fmax(0.001, fmin(0.02, (until ? until : next) - now)));
        ssize_t r = recv(fd, buf, sizeof buf, 0);
        if (r <= 0) continue;
        msg_t m;
        if (!decode(buf, (size_t)r, &m) || m.token_len != 6 || m.code < 64) continue;
        for (unsigned long i = 0; i < requests; i++) {
            if (memcmp(tokens[i], m.token, 6) != 0) continue;
            responses++;
            answers[i]++;
            char code[16], err[200];
            device_config_t config;
            bytes_t body = {.len = m.payload_len};
            memcpy(body.data, m.payload, m.payload_len < sizeof body.data ? m.payload_len : sizeof body.data);
            if (m.code != COAP_RESPONSE_CODE(205)) {
                dotted(m.code, code, sizeof code);
                snprintf(err, sizeof err, "expected 2.05, got %s", code);
            } else if (decode_config(&body, &config, err, sizeof err)) {
                break;
            }
            errors++;
            if (!first_error[0]) snprintf(first_error, sizeof first_error, "%s", err);
            break;
        }
    }
    close(fd);
    unsigned long answered = 0;
    for (unsigned long i = 0; i < requests; i++) answered += answers[i] > 0;
    double missing = requests ? 1 - (double)answered / (double)requests : 1;
    bool pass = requests > 0 && errors == 0 && missing <= max_error_rate;
    printf("LOAD %s group=%s requests=%lu answered=%lu responses=%lu errors=%lu timeouts=%lu rps=%.1f seconds=%.1f",
           label, a->mcast, requests, answered, responses, errors, requests - answered, pace, a->seconds);
    if (first_error[0]) quote(first_error), printf(" first_error=\"%s\"", first_error);
    printf(" result=%s\n", pass ? "PASS" : "FAIL");
    fflush(stdout);
    return pass;
}

/* ── OSCORE contexts ──────────────────────────────────────────────────────── */

bool oscore_conf_read(const char *dir, oscore_conf_t *out) {
    if (!dir) return false;
    char path[1024], line[512];
    snprintf(path, sizeof path, "%s/oscore.conf", dir);
    FILE *f = fopen(path, "r");
    if (!f) return false;
    *out = (oscore_conf_t){.base = 0x80, .clients = 64};
    while (fgets(line, sizeof line, f)) {
        if (line[0] == '#') continue;
        char *eq = strchr(line, '=');
        if (!eq) continue;
        *eq = 0;
        char *v = eq + 1;
        v[strcspn(v, "\r\n ")] = 0;
        if (!strcmp(line, "master_secret")) snprintf(out->secret, sizeof out->secret, "%s", v);
        else if (!strcmp(line, "master_salt")) snprintf(out->salt, sizeof out->salt, "%s", v);
        else if (!strcmp(line, "server_id_base")) out->base = (int)strtol(v, NULL, 16);
        else if (!strcmp(line, "clients")) out->clients = atoi(v);
    }
    fclose(f);
    return out->secret[0] != 0;
}

/* Where a client's sequence numbers start. A server remembers the sequence
 * numbers it has seen from a Sender ID, so a later load test (another run, or
 * another app's) mustn't start over at 0: it starts from the clock, 10,000
 * numbers a second, above what an earlier one could have used. It wraps every
 * ~2.3 days. The Java, Go, Python and Rust apps do the same. */
static uint64_t clock_sequence(void) {
    return (uint64_t)(time(NULL) % 200000) * 10000;
}

coap_oscore_conf_t *oscore_client(const oscore_conf_t *conf, int id, bool wrong_key) {
    return oscore_client_from(conf, id, wrong_key, 0);
}

coap_oscore_conf_t *oscore_client_from(const oscore_conf_t *conf, int id, bool wrong_key, uint64_t skip) {
    char secret[sizeof conf->secret];
    snprintf(secret, sizeof secret, "%s", conf->secret);
    if (wrong_key) {
        /* Flip a bit of the first byte, so the server can't decrypt. */
        static const char hex[] = "0123456789abcdef";
        const char *p = strchr(hex, secret[1] | 0x20);
        if (p) secret[1] = hex[((p - hex) ^ 1) & 0xf];
    }
    char text[1024];
    int n = snprintf(text, sizeof text,
                     "master_secret,hex,\"%s\"\n"
                     "master_salt,hex,\"%s\"\n"
                     "sender_id,hex,\"%02x\"\n"
                     "recipient_id,hex,\"%02x\"\n"
                     "replay_window,integer,32\n",
                     secret, conf->salt, id, (conf->base + id) & 0xff);
    coap_str_const_t mem = {(size_t)n, (const uint8_t *)text};
    return coap_new_oscore_conf(mem, NULL, NULL, clock_sequence() + skip);
}
