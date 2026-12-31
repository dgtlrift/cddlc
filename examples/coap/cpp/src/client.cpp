// The contract's client requests against one server URI (coaps+tcp://host:port).
#include <chrono>
#include <cstdio>
#include <cstring>
#include <netdb.h>
#include <random>
#include <sys/socket.h>

#include "app.hpp"

namespace app {

static uint64_t now_ms() {
    using namespace std::chrono;
    return static_cast<uint64_t>(duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count());
}

static Reply reply_of(const coap_pdu_t *pdu) {
    Reply r;
    coap_pdu_code_t code = coap_pdu_get_code(pdu);
    char buf[16];
    std::snprintf(buf, sizeof buf, "%d.%02d", code >> 5, code & 0x1f);
    r.code = buf;
    r.format = option_uint(pdu, COAP_OPTION_CONTENT_FORMAT);
    size_t len = 0, offset = 0, total = 0;
    const uint8_t *data = nullptr;
    if (coap_get_data_large(pdu, &len, &data, &offset, &total)) r.payload.assign(data, data + len);
    return r;
}

static bool same(coap_bin_const_t t, const Bytes &tok) {
    return !tok.empty() && t.length == tok.size() && std::memcmp(t.s, tok.data(), tok.size()) == 0;
}

coap_response_t Client::on_response(coap_session_t *session, const coap_pdu_t *, const coap_pdu_t *received,
                                    coap_mid_t) {
    auto *c = static_cast<Client *>(coap_session_get_app_data(session));
    if (!c) return COAP_RESPONSE_OK;
    coap_bin_const_t tok = coap_pdu_get_token(received);
    if (same(tok, c->obs_token_)) {
        if (c->on_note_) c->on_note_(reply_of(received));
        else c->notes_.push_back(reply_of(received));
    } else if (same(tok, c->token_)) {
        c->reply_ = reply_of(received);
    }
    return COAP_RESPONSE_OK;
}

void Client::on_nack(coap_session_t *session, const coap_pdu_t *, coap_nack_reason_t, coap_mid_t) {
    if (auto *c = static_cast<Client *>(coap_session_get_app_data(session))) c->failed_ = true;
}

// scheme://host:port, with [ipv6].
static bool split(const std::string &uri, std::string &host, unsigned &port) {
    std::size_t p = uri.find("://");
    if (p == std::string::npos) return false;
    p += 3;
    std::size_t end;
    if (p < uri.size() && uri[p] == '[') {
        end = uri.find(']', ++p);
        if (end == std::string::npos) return false;
    } else {
        end = uri.find_first_of(":/", p);
        if (end == std::string::npos) end = uri.size();
    }
    host = uri.substr(p, end - p);
    std::size_t colon = uri.find(':', end);
    port = colon == std::string::npos ? 0 : static_cast<unsigned>(std::atoi(uri.c_str() + colon + 1));
    return port != 0;
}

Client::Client(coap_context_t *ctx, unsigned timeout_ms) : ctx_(ctx), timeout_ms_(timeout_ms) {
    // A token of our own: libcoap's (coap_session_new_token) count from 1 in
    // every session, so two clients' tokens collide, and a server that finds
    // a response's OSCORE context by token (Californium) mixes up two
    // clients' requests. A random base per client, then a count.
    std::random_device rd;
    token_base_ = (static_cast<uint64_t>(rd()) << 32) ^ rd();
}

std::unique_ptr<Client> Client::open(coap_context_t *ctx, const std::string &uri, const Pki &pki,
                                     unsigned timeout_ms, std::string &why, coap_oscore_conf_t *oscore) {
    // oscore is ours to free until libcoap takes it.
    std::unique_ptr<coap_oscore_conf_t, int (*)(coap_oscore_conf_t *)> osc(oscore, coap_delete_oscore_conf);
    const Transport *t = transport_by_scheme(uri);
    if (!t) {
        why = "unknown URI scheme in " + uri;
        return nullptr;
    }
    if (t->unsupported) {
        why = t->unsupported;
        return nullptr;
    }
    if (t->secure && !pki.loaded) {
        why = std::string(t->id) + " needs certificates: --pki DIR";
        return nullptr;
    }
    std::unique_ptr<Client> c(new Client(ctx, timeout_ms));
    unsigned port;
    if (!split(uri, c->host_, port)) {
        why = "can't read host and port in " + uri;
        return nullptr;
    }
    addrinfo hints{}, *res;
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = t->stream() ? SOCK_STREAM : SOCK_DGRAM;
    if (getaddrinfo(c->host_.c_str(), std::to_string(port).c_str(), &hints, &res) != 0) {
        why = "can't resolve " + c->host_;
        return nullptr;
    }
    coap_address_t dst;
    coap_address_init(&dst);
    dst.size = res->ai_addrlen;
    std::memcpy(&dst.addr, res->ai_addr, res->ai_addrlen);
    freeaddrinfo(res);

    coap_register_response_handler(ctx, on_response);
    coap_register_nack_handler(ctx, on_nack);
    if (osc && t->proto != COAP_PROTO_UDP) {
        why = std::string("OSCORE over ") + t->id + ": the load test uses it over UDP only";
        return nullptr;
    }
    if (osc) {
        c->session_.reset(coap_new_client_session_oscore(ctx, nullptr, &dst, t->proto, osc.release()));
    } else if (t->secure) {
        coap_dtls_pki_t setup = pki.client(c->host_);
        c->session_.reset(coap_new_client_session_pki(ctx, nullptr, &dst, t->proto, &setup));
    } else {
        c->session_.reset(coap_new_client_session(ctx, nullptr, &dst, t->proto));
    }
    if (!c->session_) {
        why = "can't connect to " + uri;
        return nullptr;
    }
    coap_session_set_app_data(c->session_.get(), c.get());
    return c;
}

void Client::run_until(unsigned ms, const std::function<bool()> &done) {
    uint64_t until = now_ms() + ms;
    while (!done() && !failed_ && now_ms() < until) coap_io_process(ctx_, 50);
}

Reply Client::request(coap_pdu_code_t code, const std::string &path, const Bytes *body, int format, int accept,
                      bool observe) {
    Reply none{"error", -1, {}};
    coap_pdu_t *pdu = coap_new_pdu(non_ && !observe ? COAP_MESSAGE_NON : COAP_MESSAGE_CON, code, session_.get());
    if (!pdu) return none;
    uint64_t t = token_base_ ^ tokens_++;
    Bytes tok(8);
    for (int i = 0; i < 8; i++) tok[i] = static_cast<uint8_t>(t >> (56 - 8 * i));
    coap_add_token(pdu, tok.size(), tok.data());
    // Options in number order: Observe 6, Uri-Path 11, Content-Format 12, Accept 17.
    if (observe) {
        add_option_uint(pdu, COAP_OPTION_OBSERVE, COAP_OBSERVE_ESTABLISH);
        obs_token_ = tok;
    } else {
        token_ = tok;
    }
    for (std::size_t p = 0; p < path.size();) {
        while (p < path.size() && path[p] == '/') p++;
        std::size_t n = path.find('/', p);
        if (n == std::string::npos) n = path.size();
        if (n > p) {
            coap_add_option(pdu, COAP_OPTION_URI_PATH, n - p, reinterpret_cast<const uint8_t *>(path.data() + p));
        }
        p = n;
    }
    if (format >= 0) add_option_uint(pdu, COAP_OPTION_CONTENT_FORMAT, static_cast<unsigned>(format));
    if (accept >= 0) add_option_uint(pdu, COAP_OPTION_ACCEPT, static_cast<unsigned>(accept));
    // Block-wise (Block1) when it's more than a message holds. libcoap may
    // send the body again after a timeout here, so it gets its own copy and
    // deletes it when it's done.
    if (body && !body->empty()) {
        auto *copy = new Bytes(*body);
        coap_add_data_large_request(
            session_.get(), pdu, copy->size(), copy->data(),
            [](coap_session_t *, void *p) { delete static_cast<Bytes *>(p); }, copy);
    }
    reply_.reset();
    failed_ = false;
    if (coap_send(session_.get(), pdu) == COAP_INVALID_MID) return none;
    if (observe) return Reply{"sent", -1, {}};
    run_until(timeout_ms_, [this] { return reply_.has_value(); });
    token_.clear();
    if (!reply_) return Reply{failed_ ? "error" : "timeout", -1, {}};
    return std::move(*reply_);
}

Reply Client::get(const std::string &path, int accept) {
    return request(COAP_REQUEST_CODE_GET, path, nullptr, -1, accept, false);
}

Reply Client::put(const std::string &path, const Bytes &body, int format) {
    return request(COAP_REQUEST_CODE_PUT, path, &body, format, -1, false);
}

Reply Client::post(const std::string &path, const Bytes &body, int format) {
    return request(COAP_REQUEST_CODE_POST, path, &body, format, -1, false);
}

std::vector<std::string> Client::discover() {
    std::vector<std::string> links;
    Reply r = get("/.well-known/core", -1);
    std::string body(r.payload.begin(), r.payload.end());
    for (std::size_t i = body.find('<'); i != std::string::npos; i = body.find('<', i)) {
        std::size_t j = body.find('>', ++i);
        if (j == std::string::npos) break;
        links.push_back(body.substr(i, j - i));
        i = j;
    }
    return links;
}

std::vector<Reply> Client::observe(const std::string &path, std::size_t count, unsigned wait_ms,
                                   const std::function<void()> &between) {
    notes_.clear();
    if (request(COAP_REQUEST_CODE_GET, path, nullptr, -1, -1, true).code != "sent") return {};
    uint64_t until = now_ms() + wait_ms;
    for (std::size_t have = 0; have < count;) {
        uint64_t now = now_ms();
        run_until(now < until ? static_cast<unsigned>(until - now) : 0, [&] { return notes_.size() > have; });
        if (notes_.size() <= have) break;
        have = notes_.size();
        if (have < count && between) between();
    }
    // Deregister (RFC 7641 §3.6), then let it go out.
    coap_binary_t tok = {obs_token_.size(), obs_token_.data()};
    coap_cancel_observe(session_.get(), &tok, COAP_MESSAGE_CON);
    failed_ = false;
    run_until(100, [] { return false; });
    obs_token_.clear();
    std::vector<Reply> out = std::move(notes_);
    notes_.clear();
    if (out.size() > count) out.resize(count);
    return out;
}

void Client::poll(unsigned ms) {
    bool failed = failed_;
    failed_ = false;
    run_until(ms, [] { return false; });
    failed_ = failed;
}

bool Client::observe_start(const std::string &path, std::function<void(const Reply &)> on) {
    on_note_ = std::move(on);
    if (request(COAP_REQUEST_CODE_GET, path, nullptr, -1, -1, true).code == "sent") return true;
    on_note_ = nullptr;
    return false;
}

void Client::observe_stop() {
    // Deregister (RFC 7641 §3.6), then let it go out.
    coap_binary_t tok = {obs_token_.size(), obs_token_.data()};
    coap_cancel_observe(session_.get(), &tok, COAP_MESSAGE_CON);
    poll(100);
    obs_token_.clear();
    on_note_ = nullptr;
}

} // namespace app
