/* The load test's phases beyond the mix (load_phases.c), for load.c. */
#ifndef COAP_LOAD_PHASES_H
#define COAP_LOAD_PHASES_H

#include "app.h"

/* Each prints its LOAD line; true when it passes. */
bool dedup_phase(const load_args_t *a, const char *label, const bytes_t *readings);
bool multicast_phase(const load_args_t *a, const char *label, double max_error_rate);

/* DIR/oscore.conf: the master secret and salt (hex), server_id_base and the
 * client count. */
typedef struct {
    char secret[128], salt[128];
    int base, clients;
} oscore_conf_t;

bool oscore_conf_read(const char *dir, oscore_conf_t *out);
/* Client id's OSCORE configuration (1 to clients): Sender ID id, and the
 * server's Sender ID toward it as its Recipient ID; sequence numbers from the
 * clock. wrong_key flips a bit of the master secret. */
coap_oscore_conf_t *oscore_client(const oscore_conf_t *conf, int id, bool wrong_key);
/* The same, its sequence numbers starting skip numbers further on (a retry's
 * context, so its first request isn't a replay of the last one's). */
coap_oscore_conf_t *oscore_client_from(const oscore_conf_t *conf, int id, bool wrong_key, uint64_t skip);

#endif
