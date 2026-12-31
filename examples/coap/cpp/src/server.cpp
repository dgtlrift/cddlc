// The contract's server: /3303/0 (SenML readings: GET, Observe, POST),
// /config (GET, PUT) and /stats (GET), over each transport asked for. libcoap
// serves /.well-known/core from the resources' attributes, and handles
// Observe: coap_resource_notify_observers() sends each observer a
// notification, made by the GET handler.
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <netdb.h>
#include <sys/socket.h>
#include <unistd.h>

#include "app.hpp"

namespace app {

using namespace coap_device;

static uint64_t now_ms() {
    using namespace std::chrono;
    return static_cast<uint64_t>(duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count());
}

// A temperature record: {0: name, 6: time, 2: celsius}. cddlc turns
// senml-record's optional value choice into one struct per alternative
// (SenmlRecordAlt1 has no value, Alt2 a numeric one, Alt3 a string, ...), and
// SenmlRecord is the choice between them. A `number` is a std::variant of
// int64_t and double. Strings are std::string_view, so these point at
// literals.
static SenmlRecordAlt2 temperature(std::string_view name, double celsius, int64_t time) {
    SenmlRecordAlt2 r;
    r.name = name;
    r.time = time;
    r.value = celsius;
    return r;
}

static Bytes initial_pack() {
    SenmlRecordAlt2 r = temperature("temp", 21.0, 0);
    r.base_name = "urn:dev:ow:10e2073a01080063:";
    r.base_unit = "Cel";
    SenmlPack p;
    p.items.push_back(SenmlRecord::make_Alt2(r));
    return encode_value(p).value_or(Bytes{});
}

// ── Request handling ──────────────────────────────────────────────────────────

static void respond(coap_pdu_t *resp, coap_pdu_code_t code, int format = -1, const std::string &text = {}) {
    coap_pdu_set_code(resp, code);
    if (format >= 0) add_option_uint(resp, COAP_OPTION_CONTENT_FORMAT, static_cast<unsigned>(format));
    if (!text.empty()) coap_add_data(resp, text.size(), reinterpret_cast<const uint8_t *>(text.data()));
}

// A 2.05 with a body that may need several messages: libcoap sends it
// block-wise (Block2), and deletes the copy when it's done with it.
static void respond_body(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                         const coap_string_t *query, coap_pdu_t *resp, int format, Bytes body) {
    auto *copy = new Bytes(std::move(body));
    coap_pdu_set_code(resp, COAP_RESPONSE_CODE_CONTENT);
    coap_add_data_large_response(
        r, session, req, resp, query, static_cast<uint16_t>(format), -1, 0, copy->size(), copy->data(),
        [](coap_session_t *, void *p) { delete static_cast<Bytes *>(p); }, copy);
}

// 4.06 when the client accepts only a format this resource doesn't serve.
static bool acceptable(const coap_pdu_t *req, coap_pdu_t *resp, int format) {
    int accept = option_uint(req, COAP_OPTION_ACCEPT);
    if (accept >= 0 && accept != format) {
        respond(resp, COAP_RESPONSE_CODE_NOT_ACCEPTABLE);
        return false;
    }
    return true;
}

// 4.15 when the payload isn't in this resource's format.
static bool supported(const coap_pdu_t *req, coap_pdu_t *resp, int format) {
    if (option_uint(req, COAP_OPTION_CONTENT_FORMAT) != format) {
        respond(resp, COAP_RESPONSE_CODE_UNSUPPORTED_CONTENT_FORMAT);
        return false;
    }
    return true;
}

// 4.00 with the decoder's message: the generated decoders fail for bytes that
// don't decode and for a value that breaks a constraint.
static void bad_request(coap_pdu_t *resp, const std::string &why) {
    respond(resp, COAP_RESPONSE_CODE_BAD_REQUEST, TEXT_PLAIN, why);
}

// The whole body: libcoap puts a block-wise one back together
// (COAP_BLOCK_SINGLE_BODY) before it calls the handler.
static Bytes payload(const coap_pdu_t *req) {
    size_t len = 0, offset = 0, total = 0;
    const uint8_t *data = nullptr;
    if (!coap_get_data_large(req, &len, &data, &offset, &total)) return {};
    return Bytes(data, data + len);
}

static Server &server_of(coap_resource_t *r) {
    return *static_cast<Server *>(coap_resource_get_userdata(r));
}

// GET: the stored value, decoded and encoded again, so the bytes a client
// reads are the generated encoder's.
template <class T>
static void get_value(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req, const coap_string_t *query,
                      coap_pdu_t *resp, int format, const Bytes &stored) {
    if (!acceptable(req, resp, format)) return;
    T value;
    std::string why;
    std::optional<Bytes> out;
    if (!decode_all(stored, value, why) || !(out = encode_value(value))) {
        respond(resp, COAP_RESPONSE_CODE_INTERNAL_ERROR, TEXT_PLAIN, why.empty() ? "can't encode it" : why);
        return;
    }
    respond_body(r, session, req, query, resp, format, std::move(*out));
}

// PUT or POST: decoded first, so a value that doesn't decode, or breaks a
// constraint (interval .le 3600), never reaches the device's state.
template <class T> static bool accept_value(const coap_pdu_t *req, coap_pdu_t *resp, int format, Bytes &stored) {
    if (!supported(req, resp, format)) return false;
    Bytes in = payload(req);
    T value;
    std::string why;
    if (!decode_all(in, value, why)) {
        bad_request(resp, why);
        return false;
    }
    stored = std::move(in);
    respond(resp, COAP_RESPONSE_CODE_CHANGED);
    return true;
}

void Server::get_readings(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                          const coap_string_t *query, coap_pdu_t *resp) {
    get_value<SenmlPack>(r, session, req, query, resp, SENML_CBOR, server_of(r).pack_);
}

void Server::post_readings(coap_resource_t *r, coap_session_t *, const coap_pdu_t *req, const coap_string_t *,
                           coap_pdu_t *resp) {
    Server &s = server_of(r);
    if (!accept_value<SenmlPack>(req, resp, SENML_CBOR, s.pack_)) return;
    s.posts_++;
    coap_resource_notify_observers(r, nullptr);
}

void Server::get_config(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                        const coap_string_t *query, coap_pdu_t *resp) {
    get_value<DeviceConfig>(r, session, req, query, resp, CBOR, server_of(r).config_);
}

void Server::put_config(coap_resource_t *r, coap_session_t *, const coap_pdu_t *req, const coap_string_t *,
                        coap_pdu_t *resp) {
    Server &s = server_of(r);
    if (accept_value<DeviceConfig>(req, resp, CBOR, s.config_)) s.puts_++;
}

// /stats: a device-stats map, for the load test's duplicate check.
void Server::get_stats(coap_resource_t *r, coap_session_t *session, const coap_pdu_t *req,
                       const coap_string_t *query, coap_pdu_t *resp) {
    Server &s = server_of(r);
    if (!acceptable(req, resp, CBOR)) return;
    DeviceStats stats;
    stats.posts = s.posts_;
    stats.puts = s.puts_;
    respond_body(r, session, req, query, resp, CBOR, encode_value(stats).value_or(Bytes{}));
}

// ── Start-up ──────────────────────────────────────────────────────────────────

static bool resolve(const std::string &host, uint16_t port, int socktype, coap_address_t &out) {
    addrinfo hints{}, *res;
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = socktype;
    if (getaddrinfo(host.c_str(), std::to_string(port).c_str(), &hints, &res) != 0) return false;
    coap_address_init(&out);
    out.size = res->ai_addrlen;
    std::memcpy(&out.addr, res->ai_addr, res->ai_addrlen);
    freeaddrinfo(res);
    return true;
}

// A port the system says is free: libcoap doesn't report the one it bound for
// port 0. (A small race; fine for tests.)
static uint16_t free_port(const std::string &host, bool stream) {
    int type = stream ? SOCK_STREAM : SOCK_DGRAM;
    coap_address_t a;
    if (!resolve(host, 0, type, a)) return 0;
    int fd = socket(a.addr.sa.sa_family, type, 0);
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

// A resource with its handlers, its link-format attributes (ct, title), and
// this server as its user data.
static coap_resource_t *add_resource(coap_context_t *ctx, Server *s, int flags, const char *path, const char *ct,
                                     const char *title,
                                     std::initializer_list<std::pair<coap_request_t, coap_method_handler_t>> handlers) {
    coap_resource_t *r = coap_resource_init(coap_make_str_const(path), flags);
    coap_resource_set_userdata(r, s);
    for (auto [method, handler] : handlers) coap_register_request_handler(r, method, handler);
    coap_add_attr(r, coap_make_str_const("ct"), coap_make_str_const(ct), 0);
    coap_add_attr(r, coap_make_str_const("title"), coap_make_str_const(title), 0);
    coap_add_resource(ctx, r);
    return r;
}

bool Server::start(coap_context_t *ctx, const std::string &host, int base_port, const std::vector<const Transport *> &ts,
                   const Pki &pki, std::vector<std::string> &uris, unsigned tick_ms, const std::string &mcast,
                   const std::string &mcast_if) {
    pack_ = initial_pack();
    std::optional<Bytes> config = fixture("config-default");
    if (!config) return false;
    config_ = std::move(*config);
    tick_ms_ = tick_ms;
    next_tick_ms_ = now_ms() + tick_ms;

    // COAP_RESOURCE_FLAGS_HAS_MCAST_SUPPORT: libcoap answers a request sent
    // to a multicast group only for resources that say they take one.
    int flags = mcast.empty() ? 0 : COAP_RESOURCE_FLAGS_HAS_MCAST_SUPPORT;
    readings_ = add_resource(ctx, this, flags, "3303/0", "112", "\"Temperature\"",
                             {{COAP_REQUEST_GET, get_readings}, {COAP_REQUEST_POST, post_readings}});
    coap_resource_set_get_observable(readings_, 1);
    add_resource(ctx, this, flags, "config", "60", "\"Device configuration\"",
                 {{COAP_REQUEST_GET, get_config}, {COAP_REQUEST_PUT, put_config}});
    add_resource(ctx, this, flags, "stats", "60", "\"Requests processed\"", {{COAP_REQUEST_GET, get_stats}});

    if (pki.loaded) {
        coap_dtls_pki_t setup = pki.server();
        if (!coap_context_set_pki(ctx, &setup)) {
            std::fprintf(stderr, "coap-device: can't load %s\n", pki.cert.c_str());
            return false;
        }
    }
    uris.clear();
    for (const Transport *t : ts) {
        uint16_t port = base_port ? static_cast<uint16_t>(base_port + t->port_offset) : free_port(host, t->stream());
        coap_address_t addr;
        if (!port || !resolve(host, port, t->stream() ? SOCK_STREAM : SOCK_DGRAM, addr) ||
            !coap_new_endpoint(ctx, &addr, t->proto)) {
            std::fprintf(stderr, "coap-device: can't listen on %s:%u over %s\n", host.c_str(), port, t->id);
            return false;
        }
        bool v6 = host.find(':') != std::string::npos;
        uris.push_back(std::string(t->scheme) + "://" + (v6 ? "[" + host + "]" : host) + ":" + std::to_string(port));
    }
    if (!mcast.empty()) {
        // The group (GROUP:PORT, --mcast): an endpoint on every address and
        // the group's port, joined to the group on --mcast-if. Answers go out
        // from the server's address (RFC 7252 §8.2).
        std::size_t colon = mcast.rfind(':');
        coap_address_t any;
        if (colon == std::string::npos ||
            !resolve("0.0.0.0", static_cast<uint16_t>(std::atoi(mcast.c_str() + colon + 1)), SOCK_DGRAM, any) ||
            !coap_new_endpoint(ctx, &any, COAP_PROTO_UDP) ||
            coap_join_mcast_group_intf(ctx, mcast.substr(0, colon).c_str(),
                                       mcast_if.empty() ? nullptr : mcast_if.c_str()) != 0) {
            std::fprintf(stderr, "coap-device: can't serve multicast group %s on %s\n", mcast.c_str(),
                         mcast_if.empty() ? "?" : mcast_if.c_str());
            return false;
        }
    }
    return true;
}

// The simulated sensor (--tick-ms): a new reading every tick, notified to
// observers. Off by default, so nothing but a client changes the readings. A
// real device reads its sensor here, or wherever a new value arrives.
void Server::poll() {
    if (!tick_ms_ || now_ms() < next_tick_ms_) return;
    next_tick_ms_ += tick_ms_;
    ticks_++;
    SenmlPack p;
    p.items.push_back(SenmlRecord::make_Alt2(temperature("temp", 21.0 + static_cast<double>(ticks_ % 8) * 0.25, ticks_)));
    if (std::optional<Bytes> b = encode_value(p)) pack_ = std::move(*b);
    coap_resource_notify_observers(readings_, nullptr);
}

} // namespace app
