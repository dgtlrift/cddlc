// The C++ CoAP reference application: libcoap through a small RAII layer, with
// the types and CBOR codec cddlc generates from ../schema/coap-device.cddl.
// See README.md, and the contract in ../README.md.
#pragma once

#include <coap3/coap.h>

#include <algorithm>
#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <set>
#include <string>
#include <vector>

#include "coap-device.hpp"

namespace app {

constexpr int SENML_CBOR = 112; // application/senml+cbor (RFC 8428)
constexpr int CBOR = 60;        // application/cbor (RFC 8949)
constexpr int TEXT_PLAIN = 0;

// ── Bytes and the generated codec ────────────────────────────────────────────

using Bytes = std::vector<uint8_t>;

// A fixture's bytes (from COAP_FIXTURES, or the schema's fixtures); nothing,
// with a message on stderr, when it isn't there.
std::optional<Bytes> fixture(const std::string &name);
std::string hex(const Bytes &b);

// The allocator the generated decoders use for what they allocate.
const coap_device::Callbacks &callbacks();

// Decodes all of `in` into `out`, or sets `why` to the decoder's message
// (where, what was expected, what was found) and returns false. Strings in
// `out` point into `in`, so `in` has to outlive it.
template <class T> bool decode_all(const Bytes &in, T &out, std::string &why) {
    coap_device::DecodeError err;
    if (coap_device::decode_bytes(in.data(), in.size(), out, callbacks(), nullptr, &err) >= 0) return true;
    why = err.message();
    return false;
}

// `v` encoded, or nothing if it can't be (a value the schema doesn't allow).
// NanoCBOR writes into a fixed buffer and counts what didn't fit, so this
// grows the buffer to the count and encodes again.
template <class T> std::optional<Bytes> encode_value(const T &v) {
    Bytes out(256);
    for (;;) {
        nanocbor_encoder_t enc;
        nanocbor_encoder_init(&enc, out.data(), out.size());
        int rc = coap_device::encode(&enc, v);
        std::size_t n = nanocbor_encoded_len(&enc);
        if (rc >= 0 && n <= out.size()) {
            out.resize(n);
            return out;
        }
        if (n <= out.size()) return std::nullopt;
        out.resize(std::max(n, out.size() * 2));
    }
}

// ── libcoap, RAII ────────────────────────────────────────────────────────────
// libcoap's objects are C handles with free functions; these own them.

struct FreeContext {
    void operator()(coap_context_t *c) const { coap_free_context(c); }
};
using Context = std::unique_ptr<coap_context_t, FreeContext>;

struct ReleaseSession {
    void operator()(coap_session_t *s) const {
        coap_session_set_app_data(s, nullptr);
        coap_session_release(s);
    }
};
using Session = std::unique_ptr<coap_session_t, ReleaseSession>;

// A context set up as every command uses it: libcoap does block-wise
// transfers (RFC 7959) and hands the handlers whole bodies.
Context new_context();

// An option's unsigned value, or -1 when it's absent.
int option_uint(const coap_pdu_t *pdu, coap_option_num_t num);
void add_option_uint(coap_pdu_t *pdu, coap_option_num_t num, unsigned value);

// ── Transports and certificates ──────────────────────────────────────────────

struct Transport {
    const char *id;
    const char *scheme;
    bool secure;
    int port_offset;
    coap_proto_t proto;
    const char *unsupported; // why this app can't do it, or nullptr

    bool stream() const { return proto == COAP_PROTO_TCP || proto == COAP_PROTO_TLS; }
};

const std::vector<Transport> &transports();
const Transport *transport_by_id(const std::string &id);
const Transport *transport_by_scheme(const std::string &uri);

// This node's key and certificate, and the CA it trusts: DIR/NAME.key,
// DIR/NAME.crt and DIR/ca.crt, as ../pki/make-pki.sh writes them.
struct Pki {
    bool loaded = false;
    std::string key, cert, ca;

    // No dir: nothing loaded, and true. A file missing: false.
    static bool load(const char *dir, const std::string &name, Pki &out);
    // A server's setup: it requires the client's certificate.
    coap_dtls_pki_t server() const;
    // A client's setup: it presents its certificate and checks that the
    // server's names `host`, which has to outlive the session.
    coap_dtls_pki_t client(const std::string &host) const;
};

// ── Server ───────────────────────────────────────────────────────────────────

class Server {
  public:
    // Serves the contract's resources on ctx over each transport; one URI per
    // transport in `uris`. tick_ms > 0 turns on the simulated sensor; mcast
    // (GROUP:PORT, with mcast_if) also serves that multicast group. ctx has
    // to be freed before this Server goes: its resources point here.
    bool start(coap_context_t *ctx, const std::string &host, int base_port, const std::vector<const Transport *> &ts,
               const Pki &pki, std::vector<std::string> &uris, unsigned tick_ms, const std::string &mcast = {},
               const std::string &mcast_if = {});
    // Runs the simulated sensor when it's due; call from the event loop.
    void poll();

  private:
    static void get_readings(coap_resource_t *, coap_session_t *, const coap_pdu_t *, const coap_string_t *,
                             coap_pdu_t *);
    static void post_readings(coap_resource_t *, coap_session_t *, const coap_pdu_t *, const coap_string_t *,
                              coap_pdu_t *);
    static void get_config(coap_resource_t *, coap_session_t *, const coap_pdu_t *, const coap_string_t *,
                           coap_pdu_t *);
    static void put_config(coap_resource_t *, coap_session_t *, const coap_pdu_t *, const coap_string_t *,
                           coap_pdu_t *);
    static void get_stats(coap_resource_t *, coap_session_t *, const coap_pdu_t *, const coap_string_t *,
                          coap_pdu_t *);

    coap_resource_t *readings_ = nullptr;
    // The last payload each resource accepted. GET decodes it into the
    // generated types and encodes them again, so what a client reads went
    // through the codec both ways.
    Bytes pack_, config_;
    unsigned tick_ms_ = 0;
    uint64_t next_tick_ms_ = 0;
    int64_t ticks_ = 0;
    // Requests processed (/stats).
    uint64_t posts_ = 0, puts_ = 0;
};

// ── Client ───────────────────────────────────────────────────────────────────

struct Reply {
    std::string code; // 2.05, or "timeout" or "error"
    int format = -1;  // -1 when absent
    Bytes payload;
};

class Client {
  public:
    // A session to uri's server on ctx, or nullptr with `why`. With oscore
    // (UDP only), every request is OSCORE-protected; oscore is consumed, as
    // by coap_new_client_session_oscore, whatever happens.
    static std::unique_ptr<Client> open(coap_context_t *ctx, const std::string &uri, const Pki &pki,
                                        unsigned timeout_ms, std::string &why,
                                        coap_oscore_conf_t *oscore = nullptr);

    Reply get(const std::string &path, int accept);
    Reply put(const std::string &path, const Bytes &body, int format);
    Reply post(const std::string &path, const Bytes &body, int format);
    // The links in /.well-known/core.
    std::vector<std::string> discover();
    // The first `count` notifications of path's observation, then cancels it.
    // After each notification but the last, between() runs, when it's set.
    std::vector<Reply> observe(const std::string &path, std::size_t count, unsigned wait_ms,
                               const std::function<void()> &between);

    // For the load test:
    // requests go non-confirmable (the non phase);
    void set_non(bool non) { non_ = non; }
    // the session's I/O runs for ms, and notifications come in meanwhile;
    void poll(unsigned ms);
    // path is observed until observe_stop(), and on() gets the registration's
    // response and each notification, from within this client's calls.
    bool observe_start(const std::string &path, std::function<void(const Reply &)> on);
    void observe_stop();

  private:
    Client(coap_context_t *ctx, unsigned timeout_ms);
    static coap_response_t on_response(coap_session_t *, const coap_pdu_t *, const coap_pdu_t *, coap_mid_t);
    static void on_nack(coap_session_t *, const coap_pdu_t *, coap_nack_reason_t, coap_mid_t);
    // Sends one request; for anything but an observation, waits for its reply.
    Reply request(coap_pdu_code_t code, const std::string &path, const Bytes *body, int format, int accept,
                  bool observe);
    // Runs the event loop until done() or the time is up.
    void run_until(unsigned ms, const std::function<bool()> &done);

    coap_context_t *ctx_;
    unsigned timeout_ms_;
    std::string host_; // the name the server's certificate has to have
    Session session_;
    // Tokens: a random base per client, and a count of requests.
    uint64_t token_base_ = 0, tokens_ = 0;
    // The request waiting for its reply.
    Bytes token_;
    std::optional<Reply> reply_;
    bool failed_ = false;
    // The observation: its token and the notifications so far.
    Bytes obs_token_;
    std::vector<Reply> notes_;
    // Or, for observe_start, a callback per notification.
    std::function<void(const Reply &)> on_note_;
    bool non_ = false;
};

// ── Load test ────────────────────────────────────────────────────────────────

struct LoadArgs {
    std::string uri;
    const Pki *pki = nullptr;
    unsigned timeout_ms = 10000;
    int clients = 8;
    double seconds = 10, rate = 0;
    double max_errors = 0.01; // the highest error rate a phase passes with, a fraction
    std::set<std::string> features;
    std::string mcast, mcast_if; // multicast: GROUP:PORT and the interface, or empty
    const char *pki_dir = nullptr; // oscore: DIR/oscore.conf
};

// The phases beyond the mix (load_phases.cpp). Each prints its LOAD line;
// true when it passes.
bool dedup_phase(const LoadArgs &a, const std::string &label, const Bytes &readings);
bool multicast_phase(const LoadArgs &a, const std::string &label);

// DIR/oscore.conf (pki/make-pki.sh DIR oscore): the master secret and salt
// (hex), server_id_base and the client count.
struct OscoreConf {
    std::string secret, salt;
    int base = 0x80, clients = 64;

    static std::optional<OscoreConf> read(const char *dir);
    // Client id's configuration (1 to clients): Sender ID id, and the
    // server's Sender ID toward it as its Recipient ID; sequence numbers from
    // the clock, `skip` further on (a retry's context, so its first request
    // isn't a replay of the last one's). wrong_key flips a bit of the master
    // secret.
    coap_oscore_conf_t *client(int id, bool wrong_key, uint64_t skip = 0) const;
};

// The load-test features: con, non, observe, dedup, block, multicast, oscore.
const std::vector<std::string> &load_features();
// Every phase asked for against a.uri over t, a line each; true when every
// phase passes.
bool load_run(const LoadArgs &a, const Transport &t);

// ── Scenario ─────────────────────────────────────────────────────────────────

// The contract's scenario against c's server, a PASS or FAIL line per step;
// true when every step passes.
bool scenario_run(Client &c, const std::string &label);

} // namespace app
