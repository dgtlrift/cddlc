// The load test's phases beyond the mix (load.cpp): dedup and multicast, as
// the other apps' (../c/src/load_phases.c), and the OSCORE contexts for the
// oscore phase.
//
// dedup and multicast send their own datagrams from a plain socket: libcoap
// gives each message of a session a fresh Message ID and sends one copy. A
// small encoder and decoder below cover what they send and read.
#include <arpa/inet.h>
#include <cerrno>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <ctime>
#include <fstream>
#include <ifaddrs.h>
#include <netdb.h>
#include <netinet/in.h>
#include <random>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

#include "app.hpp"

namespace app {

namespace {

double now_s() {
    using namespace std::chrono;
    return duration<double>(steady_clock::now().time_since_epoch()).count();
}

std::string quoted(std::string s) {
    std::replace(s.begin(), s.end(), '"', '\'');
    return s;
}

std::string dotted(uint8_t code) {
    char buf[16];
    std::snprintf(buf, sizeof buf, "%d.%02d", code >> 5, code & 0x1f);
    return buf;
}

std::mt19937_64 &rng() {
    static thread_local std::mt19937_64 r{std::random_device{}()};
    return r;
}

Bytes random_bytes(std::size_t n) {
    Bytes b(n);
    for (uint8_t &c : b) c = static_cast<uint8_t>(rng()());
    return b;
}

// ── A datagram (RFC 7252 §3) ──────────────────────────────────────────────────

constexpr uint8_t CON = 0, NON = 1;

struct Msg {
    uint8_t type = 0, code = 0;
    uint16_t mid = 0;
    Bytes token, payload;
};

// An option, as a delta from the last one's number.
void put_option(Bytes &out, unsigned delta, const uint8_t *v, std::size_t len) {
    uint8_t d = delta < 13 ? static_cast<uint8_t>(delta) : 13, l = len < 13 ? static_cast<uint8_t>(len) : 13;
    out.push_back(static_cast<uint8_t>(d << 4 | l));
    if (d == 13) out.push_back(static_cast<uint8_t>(delta - 13));
    if (l == 13) out.push_back(static_cast<uint8_t>(len - 13));
    out.insert(out.end(), v, v + len);
}

// A request: Uri-Path (11) segments, then Content-Format (12) or Accept (17)
// when not negative, then the payload.
Bytes encode_request(uint8_t type, uint8_t code, uint16_t mid, const Bytes &token, const std::string &path,
                     int format, int accept, const Bytes *body) {
    Bytes out = {static_cast<uint8_t>(0x40 | type << 4 | token.size()), code, static_cast<uint8_t>(mid >> 8),
                 static_cast<uint8_t>(mid)};
    out.insert(out.end(), token.begin(), token.end());
    unsigned last = 0;
    for (std::size_t p = 0; p < path.size();) {
        while (p < path.size() && path[p] == '/') p++;
        std::size_t n = path.find('/', p);
        if (n == std::string::npos) n = path.size();
        if (n > p) {
            put_option(out, 11 - last, reinterpret_cast<const uint8_t *>(path.data() + p), n - p);
            last = 11;
        }
        p = n;
    }
    for (auto [num, v] : {std::pair{12u, format}, std::pair{17u, accept}}) {
        if (v < 0) continue;
        uint8_t b = static_cast<uint8_t>(v);
        put_option(out, num - last, &b, b ? 1 : 0);
        last = num;
    }
    if (body && !body->empty()) {
        out.push_back(0xff);
        out.insert(out.end(), body->begin(), body->end());
    }
    return out;
}

// The header, token and payload of a datagram; nothing when it isn't CoAP.
std::optional<Msg> decode_msg(const uint8_t *in, std::size_t len) {
    if (len < 4 || in[0] >> 6 != 1) return std::nullopt;
    Msg m;
    m.type = static_cast<uint8_t>(in[0] >> 4 & 3);
    std::size_t tkl = in[0] & 0xf;
    m.code = in[1];
    m.mid = static_cast<uint16_t>(in[2] << 8 | in[3]);
    if (tkl > 8 || 4 + tkl > len) return std::nullopt;
    m.token.assign(in + 4, in + 4 + tkl);
    std::size_t at = 4 + tkl;
    while (at < len) {
        if (in[at] == 0xff) {
            m.payload.assign(in + at + 1, in + len);
            return m;
        }
        unsigned d = in[at] >> 4, l = in[at] & 0xf;
        at++;
        if (d == 15 || l == 15) return std::nullopt;
        if (d == 13) at += 1;
        else if (d == 14) at += 2;
        if (l == 13) l = 13 + (at < len ? in[at] : 0), at += 1;
        else if (l == 14) l = 269 + (at + 1 < len ? static_cast<unsigned>(in[at] << 8 | in[at + 1]) : 0), at += 2;
        at += l;
    }
    if (at != len) return std::nullopt;
    return m;
}

// A UDP socket, closed when it goes.
class Socket {
  public:
    explicit Socket(int fd = -1) : fd_(fd) {}
    Socket(const Socket &) = delete;
    Socket &operator=(const Socket &) = delete;
    ~Socket() {
        if (fd_ >= 0) close(fd_);
    }
    int fd() const { return fd_; }
    void reset(int fd) {
        if (fd_ >= 0) close(fd_);
        fd_ = fd;
    }
    void timeout(double s) const {
        timeval tv{static_cast<time_t>(s), static_cast<suseconds_t>((s - std::floor(s)) * 1e6)};
        setsockopt(fd_, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    }
    // A datagram, or nothing when none came in time.
    std::optional<Msg> receive() const {
        uint8_t buf[2048];
        ssize_t r = recv(fd_, buf, sizeof buf, 0);
        if (r <= 0) return std::nullopt;
        return decode_msg(buf, static_cast<std::size_t>(r));
    }

  private:
    int fd_;
};

// ── /stats ────────────────────────────────────────────────────────────────────

// /stats's count of POSTs processed, or nothing with `why`.
std::optional<uint64_t> posts(const LoadArgs &a, std::string &why) {
    Context ctx = new_context();
    std::unique_ptr<Client> c = ctx ? Client::open(ctx.get(), a.uri, *a.pki, a.timeout_ms, why) : nullptr;
    if (!c) return std::nullopt;
    Reply r = c->get("/stats", CBOR);
    coap_device::DeviceStats stats;
    std::string err;
    if (r.code != "2.05") why = "GET /stats: " + r.code;
    else if (!decode_all(r.payload, stats, err)) why = "GET /stats: " + err;
    else return stats.posts;
    return std::nullopt;
}

// scheme://host:port into a socket address.
bool address(const std::string &uri, sockaddr_storage &to, socklen_t &len) {
    std::size_t p = uri.find("://");
    std::size_t colon = uri.rfind(':');
    if (p == std::string::npos || colon == std::string::npos || colon < p + 3) return false;
    std::string host = uri.substr(p + 3, colon - p - 3);
    if (!host.empty() && host[0] == '[') host = host.substr(1, host.find(']') - 1);
    addrinfo hints{}, *res;
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    if (getaddrinfo(host.c_str(), std::to_string(std::atoi(uri.c_str() + colon + 1)).c_str(), &hints, &res) != 0) {
        return false;
    }
    std::memcpy(&to, res->ai_addr, res->ai_addrlen);
    len = res->ai_addrlen;
    freeaddrinfo(res);
    return true;
}

// The dedup phase's socket, on a random port from 20000 to 32767: outside the
// ephemeral ports (Linux 32768 to 60999, macOS from 49152), so no earlier
// client of this run can have just used it. A server keeps each exchange by
// address and Message ID for EXCHANGE_LIFETIME (247 s); a reused port whose
// Message IDs it has seen gets the old answers, and the POSTs aren't
// processed.
int dedup_socket(int family) {
    for (int i = 0; i < 50; i++) {
        int fd = socket(family, SOCK_DGRAM, 0);
        if (fd < 0) return -1;
        uint16_t port = static_cast<uint16_t>(20000 + rng()() % 12768);
        sockaddr_storage local{};
        socklen_t len;
        if (family == AF_INET6) {
            auto *a6 = reinterpret_cast<sockaddr_in6 *>(&local);
            a6->sin6_family = AF_INET6;
            a6->sin6_port = htons(port);
            len = sizeof *a6;
        } else {
            auto *a4 = reinterpret_cast<sockaddr_in *>(&local);
            a4->sin_family = AF_INET;
            a4->sin_port = htons(port);
            len = sizeof *a4;
        }
        if (bind(fd, reinterpret_cast<sockaddr *>(&local), len) == 0) return fd;
        close(fd);
    }
    return -1;
}

std::optional<in_addr> iface_v4(const std::string &name) {
    ifaddrs *list;
    if (getifaddrs(&list) != 0) return std::nullopt;
    std::optional<in_addr> found;
    for (ifaddrs *i = list; i && !found; i = i->ifa_next) {
        if (i->ifa_addr && i->ifa_addr->sa_family == AF_INET && name == i->ifa_name) {
            found = reinterpret_cast<sockaddr_in *>(i->ifa_addr)->sin_addr;
        }
    }
    freeifaddrs(list);
    return found;
}

} // namespace

// ── dedup ─────────────────────────────────────────────────────────────────────

// Confirmable POSTs, each datagram sent twice, as a network that duplicates
// would. The server must process each once (RFC 7252 §4.5) and answer both
// copies (or the first, if the copy came while it was busy).
bool dedup_phase(const LoadArgs &a, const std::string &label, const Bytes &readings) {
    unsigned long pairs = static_cast<unsigned long>(std::fmax(20, std::fmin(500, a.seconds * 20)));
    std::string why, first_error;
    sockaddr_storage to{};
    socklen_t to_len = 0;
    std::optional<uint64_t> before = posts(a, why);
    Socket sock;
    if (before && address(a.uri, to, to_len)) {
        sock.reset(dedup_socket(to.ss_family));
    }
    if (!before || sock.fd() < 0 || connect(sock.fd(), reinterpret_cast<sockaddr *>(&to), to_len) != 0) {
        if (why.empty()) why = "can't reach " + a.uri + ": " + std::strerror(errno);
        std::printf("LOAD %s first_error=\"%s\" result=FAIL\n", label.c_str(), quoted(why).c_str());
        std::fflush(stdout);
        return false;
    }
    double wait = std::fmin(a.timeout_ms / 1000.0, 2.0);
    unsigned long answered = 0, both = 0, identical = 0;
    uint16_t mid = static_cast<uint16_t>(rng()());
    double t0 = now_s();
    for (unsigned long i = 0; i < pairs; i++) {
        mid++;
        Bytes dgram =
            encode_request(CON, COAP_REQUEST_CODE_POST, mid, random_bytes(4), "/3303/0", SENML_CBOR, -1, &readings);
        (void)!send(sock.fd(), dgram.data(), dgram.size(), 0);
        (void)!send(sock.fd(), dgram.data(), dgram.size(), 0);
        std::vector<Msg> got;
        sock.timeout(wait);
        while (got.size() < 2) {
            std::optional<Msg> m = sock.receive();
            if (!m) break;
            // A server may answer the copy too (with the same ACK) or not, if
            // it came while the first was being processed: either is right
            // (RFC 7252 §4.5), so don't wait long for it.
            sock.timeout(0.1);
            if (m->mid != mid) continue;
            if (m->code != COAP_RESPONSE_CODE(204)) {
                if (first_error.empty()) first_error = "expected 2.04, got " + dotted(m->code);
                continue;
            }
            got.push_back(std::move(*m));
        }
        if (!got.empty()) answered++;
        if (got.size() == 2) {
            both++;
            const Msg &x = got[0], &y = got[1];
            if (x.type == y.type && x.code == y.code && x.token == y.token && x.payload == y.payload) identical++;
        }
    }
    double elapsed = now_s() - t0;
    std::optional<uint64_t> after = posts(a, why);
    unsigned long processed = after ? static_cast<unsigned long>(*after - *before) : 0;
    unsigned long errors =
        (processed > pairs ? processed - pairs : pairs - processed) + (pairs - answered) + (after ? 0 : 1);
    if (!after && first_error.empty()) first_error = why;
    if (processed != pairs && first_error.empty()) {
        first_error = "the server processed " + std::to_string(processed) + " POSTs for " + std::to_string(pairs) +
                      " (each sent twice)";
    }
    std::printf("LOAD %s duplicates=%lu processed=%lu answered=%lu answered_twice=%lu identical=%lu errors=%lu "
                "seconds=%.1f",
                label.c_str(), pairs, processed, answered, both, identical, errors, elapsed);
    if (!first_error.empty()) std::printf(" first_error=\"%s\"", quoted(first_error).c_str());
    std::printf(" result=%s\n", errors == 0 ? "PASS" : "FAIL");
    std::fflush(stdout);
    return errors == 0;
}

// ── multicast ─────────────────────────────────────────────────────────────────

// Non-confirmable GET /config to the group, 50 a second (a modest pace,
// whatever --rate says: multicast reaches every host on the link), then the
// servers' leisure. Each must be answered by a response that decodes.
bool multicast_phase(const LoadArgs &a, const std::string &label) {
    const double pace = 50;
    std::string why, first_error;
    std::size_t colon = a.mcast.rfind(':');
    sockaddr_in to{};
    to.sin_family = AF_INET;
    Socket sock;
    if (colon == std::string::npos || inet_pton(AF_INET, a.mcast.substr(0, colon).c_str(), &to.sin_addr) != 1) {
        why = "--mcast " + a.mcast + ": not GROUP:PORT";
    } else if (sock.reset(socket(AF_INET, SOCK_DGRAM, 0)); sock.fd() < 0) {
        why = std::string("socket: ") + std::strerror(errno);
    } else {
        to.sin_port = htons(static_cast<uint16_t>(std::atoi(a.mcast.c_str() + colon + 1)));
        // TTL 1: the group stays on the link.
        unsigned char ttl = 1;
        setsockopt(sock.fd(), IPPROTO_IP, IP_MULTICAST_TTL, &ttl, sizeof ttl);
        if (!a.mcast_if.empty()) {
            std::optional<in_addr> ifa = iface_v4(a.mcast_if);
            if (!ifa) why = "no IPv4 address on " + a.mcast_if;
            else if (setsockopt(sock.fd(), IPPROTO_IP, IP_MULTICAST_IF, &*ifa, sizeof *ifa) != 0)
                why = "IP_MULTICAST_IF " + a.mcast_if + ": " + std::strerror(errno);
        }
    }
    if (!why.empty()) {
        std::printf("LOAD %s group=%s first_error=\"%s\" result=FAIL\n", label.c_str(), a.mcast.c_str(),
                    quoted(why).c_str());
        std::fflush(stdout);
        return false;
    }
    std::vector<Bytes> tokens;
    std::vector<unsigned long> answers;
    unsigned long responses = 0, errors = 0;
    uint16_t mid = static_cast<uint16_t>(rng()());
    double end = now_s() + a.seconds, next = now_s(), until = 0;
    for (;;) {
        double now = now_s();
        if (now < end && now >= next) {
            tokens.push_back(random_bytes(6));
            answers.push_back(0);
            Bytes dgram = encode_request(NON, COAP_REQUEST_CODE_GET, ++mid, tokens.back(), "/config", -1, CBOR, nullptr);
            if (sendto(sock.fd(), dgram.data(), dgram.size(), 0, reinterpret_cast<sockaddr *>(&to), sizeof to) < 0 &&
                first_error.empty()) {
                first_error = std::string("sendto: ") + std::strerror(errno);
            }
            next += 1 / pace;
            continue;
        }
        // A server waits a random leisure, up to 5 s by default, before it
        // answers a multicast request (RFC 7252 §8.2).
        if (now >= end && !until) until = now + 5.5;
        if (until && now >= until) break;
        sock.timeout(std::fmax(0.001, std::fmin(0.02, (until ? until : next) - now)));
        std::optional<Msg> m = sock.receive();
        if (!m || m->token.size() != 6 || m->code < 64) continue;
        auto it = std::find(tokens.begin(), tokens.end(), m->token);
        if (it == tokens.end()) continue;
        responses++;
        answers[static_cast<std::size_t>(it - tokens.begin())]++;
        coap_device::DeviceConfig config;
        std::string err;
        if (m->code != COAP_RESPONSE_CODE(205)) err = "expected 2.05, got " + dotted(m->code);
        else if (decode_all(m->payload, config, err)) continue;
        errors++;
        if (first_error.empty()) first_error = err;
    }
    unsigned long requests = tokens.size();
    unsigned long answered = static_cast<unsigned long>(std::count_if(answers.begin(), answers.end(), [](auto n) {
        return n > 0;
    }));
    double missing = requests ? 1 - static_cast<double>(answered) / static_cast<double>(requests) : 1;
    bool pass = requests > 0 && errors == 0 && missing <= a.max_errors;
    std::printf(
        "LOAD %s group=%s requests=%lu answered=%lu responses=%lu errors=%lu timeouts=%lu rps=%.1f seconds=%.1f",
        label.c_str(), a.mcast.c_str(), requests, answered, responses, errors, requests - answered, pace, a.seconds);
    if (!first_error.empty()) std::printf(" first_error=\"%s\"", quoted(first_error).c_str());
    std::printf(" result=%s\n", pass ? "PASS" : "FAIL");
    std::fflush(stdout);
    return pass;
}

// ── OSCORE contexts ───────────────────────────────────────────────────────────

std::optional<OscoreConf> OscoreConf::read(const char *dir) {
    if (!dir) return std::nullopt;
    std::ifstream f(std::string(dir) + "/oscore.conf");
    if (!f) return std::nullopt;
    OscoreConf out;
    for (std::string line; std::getline(f, line);) {
        if (line.empty() || line[0] == '#') continue;
        std::size_t eq = line.find('=');
        if (eq == std::string::npos) continue;
        std::string key = line.substr(0, eq), v = line.substr(eq + 1);
        v = v.substr(0, v.find_first_of("\r\n "));
        if (key == "master_secret") out.secret = v;
        else if (key == "master_salt") out.salt = v;
        else if (key == "server_id_base") out.base = static_cast<int>(std::strtol(v.c_str(), nullptr, 16));
        else if (key == "clients") out.clients = std::atoi(v.c_str());
    }
    if (out.secret.empty()) return std::nullopt;
    return out;
}

// Where a client's sequence numbers start. A server remembers the sequence
// numbers it has seen from a Sender ID, so a later load test (another run, or
// another app's) mustn't start over at 0: it starts from the clock, 10,000
// numbers a second, above what an earlier one could have used. It wraps every
// ~2.3 days. The other apps do the same.
static uint64_t clock_sequence() {
    return static_cast<uint64_t>(std::time(nullptr) % 200000) * 10000;
}

coap_oscore_conf_t *OscoreConf::client(int id, bool wrong_key, uint64_t skip) const {
    std::string s = secret;
    if (wrong_key && s.size() > 1) {
        // Flip a bit of the first byte, so the server can't decrypt.
        static const std::string hex = "0123456789abcdef";
        std::size_t p = hex.find(static_cast<char>(s[1] | 0x20));
        if (p != std::string::npos) s[1] = hex[(p ^ 1) & 0xf];
    }
    char ids[32];
    std::snprintf(ids, sizeof ids, "%02x\"\nrecipient_id,hex,\"%02x", id, (base + id) & 0xff);
    std::string text = "master_secret,hex,\"" + s + "\"\nmaster_salt,hex,\"" + salt + "\"\nsender_id,hex,\"" + ids +
                       "\"\nreplay_window,integer,32\n";
    coap_str_const_t mem = {text.size(), reinterpret_cast<const uint8_t *>(text.data())};
    return coap_new_oscore_conf(mem, nullptr, nullptr, clock_sequence() + skip);
}

} // namespace app
