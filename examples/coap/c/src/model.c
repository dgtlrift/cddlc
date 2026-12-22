/* The generated codec, wrapped for CoAP payloads, and the contract's fixtures. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "app.h"

#ifndef COAP_FIXTURES_DIR
#define COAP_FIXTURES_DIR "../schema/fixtures"
#endif

bool fixture(const char *name, bytes_t *out) {
    const char *dir = getenv("COAP_FIXTURES");
    char path[1024];
    snprintf(path, sizeof path, "%s/%s.cbor", dir && *dir ? dir : COAP_FIXTURES_DIR, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        fprintf(stderr, "coap-device: no fixture %s\n", path);
        return false;
    }
    out->len = fread(out->data, 1, sizeof out->data, f);
    fclose(f);
    return true;
}

void hex(const bytes_t *b, char *out, size_t size) {
    size_t n = 0;
    out[0] = 0;
    for (size_t i = 0; i < b->len && n + 3 < size; i++) {
        n += (size_t)snprintf(out + n, size - n, "%02x", b->data[i]);
    }
}

static void *alloc_cb(void *ctx, size_t size) {
    (void)ctx;
    return calloc(1, size);
}

static void release_cb(void *ctx, void *ptr) {
    (void)ctx;
    free(ptr);
}

static const coap_device_callbacks_t CALLBACKS = {.alloc = alloc_cb, .release = release_cb};

/* The decoder's message: where, what was expected, what was found
 * (dgtlrift/cddlc#164). */
static void explain(const bytes_t *in, char *why, size_t size) {
    coap_device_decode_error_t err;
    coap_device_decode_error(in->data, in->len, &err);
    snprintf(why, size, "%s: expected %s%s%s", err.path, err.expected,
             err.found[0] ? ", found " : "", err.found);
}

/* After a decode: false, with the decoder's message, when it failed or left
 * bytes over. */
static bool decoded(int rc, nanocbor_value_t *dec, const bytes_t *in, char *why, size_t size) {
    if (rc < 0) {
        explain(in, why, size);
        return false;
    }
    if (!nanocbor_at_end(dec)) {
        snprintf(why, size, "$: trailing data after the value");
        return false;
    }
    return true;
}

bool decode_pack(const bytes_t *in, senml_pack_t *out, char *why, size_t size) {
    nanocbor_value_t dec;
    memset(out, 0, sizeof *out);
    nanocbor_decoder_init(&dec, in->data, in->len);
    coap_device_decode_error_reset();
    return decoded(coap_device_senml_pack_decode(&dec, out, &CALLBACKS, NULL), &dec, in, why, size);
}

bool decode_config(const bytes_t *in, device_config_t *out, char *why, size_t size) {
    nanocbor_value_t dec;
    memset(out, 0, sizeof *out);
    nanocbor_decoder_init(&dec, in->data, in->len);
    coap_device_decode_error_reset();
    return decoded(coap_device_device_config_decode(&dec, out, &CALLBACKS, NULL), &dec, in, why, size);
}

bool decode_stats(const bytes_t *in, device_stats_t *out, char *why, size_t size) {
    nanocbor_value_t dec;
    memset(out, 0, sizeof *out);
    nanocbor_decoder_init(&dec, in->data, in->len);
    coap_device_decode_error_reset();
    return decoded(coap_device_device_stats_decode(&dec, out, &CALLBACKS, NULL), &dec, in, why, size);
}

bool encode_pack(const senml_pack_t *in, bytes_t *out) {
    nanocbor_encoder_t enc;
    nanocbor_encoder_init(&enc, out->data, sizeof out->data);
    if (coap_device_senml_pack_encode(&enc, in) < 0) return false;
    out->len = nanocbor_encoded_len(&enc);
    return out->len <= sizeof out->data;
}

bool encode_config(const device_config_t *in, bytes_t *out) {
    nanocbor_encoder_t enc;
    nanocbor_encoder_init(&enc, out->data, sizeof out->data);
    if (coap_device_device_config_encode(&enc, in) < 0) return false;
    out->len = nanocbor_encoded_len(&enc);
    return out->len <= sizeof out->data;
}
