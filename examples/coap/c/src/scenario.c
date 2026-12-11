/* The contract's scenario (examples/coap/README.md), against one server. Each
 * step prints one line: PASS <transport> <step>, or FAIL with why. */
#include <stdio.h>
#include <string.h>

#include "app.h"

typedef struct {
    client_t *c;
    const char *label;
    int failed;
} scenario_t;

typedef bool (*step_fn)(scenario_t *, char *why, size_t size);

static void step(scenario_t *s, const char *name, step_fn fn) {
    char why[2600] = "";
    if (fn(s, why, sizeof why)) {
        printf("PASS %s %s\n", s->label, name);
    } else {
        s->failed++;
        printf("FAIL %s %s: %s\n", s->label, name, why);
    }
    fflush(stdout);
}

static bool expect(const char *what, const reply_t *r, char *why, size_t size) {
    if (strcmp(r->code, what) == 0) return true;
    if (r->code[0] == '4' && r->payload.len) {
        snprintf(why, size, "expected %s, got %s (%.*s)", what, r->code, (int)r->payload.len,
                 (const char *)r->payload.data);
    } else {
        snprintf(why, size, "expected %s, got %s", what, r->code);
    }
    return false;
}

static bool same_bytes(const char *what, const bytes_t *want, const bytes_t *got, char *why, size_t size) {
    if (want->len == got->len && memcmp(want->data, got->data, want->len) == 0) return true;
    char w[1200], g[1200];
    hex(want, w, sizeof w);
    hex(got, g, sizeof g);
    snprintf(why, size, "expected %s%s, got %s", what, w, g);
    return false;
}

static bool discover(scenario_t *s, char *why, size_t size) {
    char links[1024];
    if (!client_discover(s->c, links, sizeof links)) {
        snprintf(why, size, "discover failed");
        return false;
    }
    const char *want[] = {"/3303/0", "/config"};
    for (size_t i = 0; i < 2; i++) {
        /* Whole links only: " /config " in " <links> ". */
        char padded[1100], needle[64];
        snprintf(padded, sizeof padded, " %s ", links);
        snprintf(needle, sizeof needle, " %s ", want[i]);
        if (!strstr(padded, needle)) {
            snprintf(why, size, "expected %s in /.well-known/core, got [%s]", want[i], links);
            return false;
        }
    }
    return true;
}

static bool config_is(scenario_t *s, const char *fixture_name, char *why, size_t size) {
    bytes_t want;
    reply_t get;
    device_config_t config;
    if (!fixture(fixture_name, &want) || !client_get(s->c, "/config", CBOR, &get)) return false;
    if (!expect("2.05", &get, why, size)) return false;
    if (get.format != CBOR) {
        snprintf(why, size, "expected Content-Format 60, got %d", get.format);
        return false;
    }
    if (!same_bytes("", &want, &get.payload, why, size)) return false;
    return decode_config(&get.payload, &config, why, size);
}

/* PUT a fixture, then GET: the same bytes. */
static bool put_config(scenario_t *s, const char *name, char *why, size_t size) {
    bytes_t body;
    reply_t put;
    if (!fixture(name, &body) || !client_put(s->c, "/config", &body, CBOR, &put)) return false;
    if (!expect("2.04", &put, why, size)) return false;
    return config_is(s, name, why, size);
}

static bool put_default(scenario_t *s, char *why, size_t size) {
    return put_config(s, "config-default", why, size);
}

static bool put_update(scenario_t *s, char *why, size_t size) {
    return put_config(s, "config-update", why, size);
}

/* interval 7200 breaks `.le 3600`: 4.00, and the configuration stays as it was. */
static bool put_invalid(scenario_t *s, char *why, size_t size) {
    bytes_t body;
    reply_t put;
    if (!fixture("config-invalid", &body) || !client_put(s->c, "/config", &body, CBOR, &put)) return false;
    if (!expect("4.00", &put, why, size)) return false;
    return config_is(s, "config-update", why, size);
}

/* CBOR sent as text/plain: 4.15. */
static bool put_wrong_format(scenario_t *s, char *why, size_t size) {
    bytes_t body;
    reply_t put;
    if (!fixture("config-default", &body) || !client_put(s->c, "/config", &body, TEXT_PLAIN, &put)) return false;
    if (!expect("4.15", &put, why, size)) return false;
    return config_is(s, "config-update", why, size);
}

/* POST the readings fixture, then GET: the same pack, byte for byte. */
static bool post_readings(scenario_t *s, char *why, size_t size) {
    bytes_t want;
    reply_t post, get;
    if (!fixture("readings", &want) || !client_post(s->c, "/3303/0", &want, SENML_CBOR, &post)) return false;
    if (!expect("2.04", &post, why, size)) return false;
    if (!client_get(s->c, "/3303/0", SENML_CBOR, &get)) return false;
    if (!expect("2.05", &get, why, size)) return false;
    if (get.format != SENML_CBOR) {
        snprintf(why, size, "expected Content-Format 112, got %d", get.format);
        return false;
    }
    return same_bytes("", &want, &get.payload, why, size);
}

static void post_fixture(void *arg) {
    scenario_t *s = arg;
    bytes_t body;
    reply_t r;
    if (fixture("readings", &body)) client_post(s->c, "/3303/0", &body, SENML_CBOR, &r);
}

/* Observe, then POST the readings fixture after each notification but the
 * last: three notifications, each a pack that decodes, the last the
 * fixture's bytes. */
static bool observe(scenario_t *s, char *why, size_t size) {
    reply_t got[3];
    bytes_t want;
    senml_pack_t pack;
    if (!fixture("readings", &want)) return false;
    size_t n = client_observe(s->c, "/3303/0", got, 3, 15000, post_fixture, s);
    if (n < 3) {
        snprintf(why, size, "expected 3 notifications, got %zu", n);
        return false;
    }
    for (size_t i = 0; i < n; i++) {
        if (!expect("2.05", &got[i], why, size)) return false;
        if (!decode_pack(&got[i].payload, &pack, why, size)) return false;
    }
    return same_bytes("the last notification ", &want, &got[2].payload, why, size);
}

bool scenario_run(client_t *c, const char *label) {
    scenario_t s = {c, label, 0};
    step(&s, "discover", discover);
    step(&s, "put-config default", put_default);
    step(&s, "put-config update", put_update);
    step(&s, "put-config constraint", put_invalid);
    step(&s, "put-config content-format", put_wrong_format);
    step(&s, "post-readings", post_readings);
    step(&s, "observe", observe);
    return s.failed == 0;
}
