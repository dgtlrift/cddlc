// The contract's command line (examples/coap/README.md).
#include <algorithm>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <poll.h>
#include <sstream>
#include <unistd.h>

#include "app.hpp"

using namespace app;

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

// What this app does beyond the scenario, as a server and as a load-test
// client: "<role> <feature> yes" or "<role> <feature> no <why>". run.sh runs a
// load-test phase when both sides have it.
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

namespace {

struct Args {
    std::string command;
    std::string host = "127.0.0.1";
    int port = 5683;
    std::string transports = "udp,tcp,sctp,dtls,tls,dtls-sctp,dtls-group-sctp";
    const char *pki_dir = nullptr;
    std::string node = "localhost";
    std::string uri;
    int count = 3;
    unsigned tick_ms = 0;
    unsigned timeout_ms = 10000;
    bool detach = false;
    int clients = 8;
    double seconds = 10, rate = 0, max_errors = 1;
    std::string features = "con";
    std::string mcast, mcast_if;
    std::vector<std::string> rest;
    Pki pki;
};

int usage(const std::string &why = {}) {
    if (!why.empty()) std::fprintf(stderr, "coap-device: %s\n", why.c_str());
    std::fputs(USAGE, stderr);
    return 2;
}

// Options go before or after the command.
bool parse(int argc, char **argv, Args &a) {
    for (int i = 1; i < argc; i++) {
        std::string s = argv[i];
        if (s == "--detach") {
            a.detach = true;
            continue;
        }
        if (s.rfind("--", 0) == 0) {
            if (i + 1 >= argc) {
                std::fprintf(stderr, "coap-device: %s needs a value\n", s.c_str());
                return false;
            }
            const char *v = argv[++i];
            if (s == "--host") a.host = v;
            else if (s == "--port") a.port = std::atoi(v);
            else if (s == "--transports") a.transports = v;
            else if (s == "--pki") a.pki_dir = v;
            else if (s == "--node") a.node = v;
            else if (s == "--uri") a.uri = v;
            else if (s == "--count") a.count = std::atoi(v);
            else if (s == "--tick-ms") a.tick_ms = static_cast<unsigned>(std::atoi(v));
            else if (s == "--timeout-ms") a.timeout_ms = static_cast<unsigned>(std::atoi(v));
            else if (s == "--clients") a.clients = std::max(1, std::atoi(v));
            else if (s == "--features") a.features = v;
            else if (s == "--mcast") a.mcast = v;
            else if (s == "--mcast-if") a.mcast_if = v;
            else if (s == "--seconds" || s == "--rate" || s == "--max-errors") {
                char *end;
                double d = std::strtod(v, &end);
                if (*end || !(d >= 0) || d > 1e9) {
                    std::fprintf(stderr, "coap-device: %s: '%s' isn't a number\n", s.c_str(), v);
                    return false;
                }
                (s == "--seconds" ? a.seconds : s == "--rate" ? a.rate : a.max_errors) = d;
            }
            else {
                std::fprintf(stderr, "coap-device: unknown option %s\n", s.c_str());
                return false;
            }
        } else if (a.command.empty()) {
            a.command = s;
        } else {
            a.rest.push_back(s);
        }
    }
    return Pki::load(a.pki_dir, a.node, a.pki);
}

// The transports in LIST; false on an unknown one.
bool transport_list(const std::string &list, std::vector<const Transport *> &out) {
    std::stringstream ss(list);
    for (std::string id; std::getline(ss, id, ',');) {
        const Transport *t = transport_by_id(id);
        if (!t) {
            std::fprintf(stderr, "coap-device: unknown transport '%s'\n", id.c_str());
            return false;
        }
        out.push_back(t);
    }
    return true;
}

const char *skip_reason(const Transport &t, const Pki &pki) {
    if (t.unsupported) return t.unsupported;
    if (t.secure && !pki.loaded) return "no certificates (--pki DIR)";
    return nullptr;
}

volatile std::sig_atomic_t stopping = 0;

// Prints LISTEN <uri> for each transport, then READY, and serves until stdin
// closes or the process is stopped.
int cmd_server(const Args &a) {
    std::vector<const Transport *> ts, serve;
    if (!transport_list(a.transports, ts)) return usage();
    for (const Transport *t : ts) {
        if (const char *why = skip_reason(*t, a.pki)) std::printf("SKIP %s: %s\n", t->id, why);
        else serve.push_back(t);
    }
    if (!a.mcast.empty() && a.mcast_if.empty()) return usage("--mcast needs --mcast-if IFACE");
    Server server; // declared before the context, so it outlives it
    Context ctx = new_context();
    std::vector<std::string> uris;
    if (!ctx || !server.start(ctx.get(), a.host, a.port, serve, a.pki, uris, a.tick_ms, a.mcast, a.mcast_if)) return 1;
    for (const std::string &u : uris) std::printf("LISTEN %s\n", u.c_str());
    std::printf("READY\n");
    std::fflush(stdout);
    std::signal(SIGTERM, [](int) { stopping = 1; });
    std::signal(SIGINT, [](int) { stopping = 1; });
    while (!stopping) {
        coap_io_process(ctx.get(), 100);
        server.poll();
        if (a.detach) continue;
        pollfd p = {0, POLLIN, 0};
        if (::poll(&p, 1, 0) > 0) {
            char buf[256];
            if (read(0, buf, sizeof buf) <= 0) break;
        }
    }
    return 0;
}

// A response's code, then its payload: CBOR as hex (with the decoder's
// message if it doesn't decode), anything else as text.
void show(const Reply &r) {
    std::printf("%s\n", r.code.c_str());
    if (r.payload.empty()) return;
    if (r.format == SENML_CBOR || r.format == CBOR) {
        std::string why;
        coap_device::SenmlPack pack;
        coap_device::DeviceConfig config;
        bool ok = r.format == SENML_CBOR ? decode_all(r.payload, pack, why) : decode_all(r.payload, config, why);
        std::printf(ok ? "%s\n" : "%s (%s)\n", hex(r.payload).c_str(), why.c_str());
    } else {
        std::printf("%.*s\n", static_cast<int>(r.payload.size()), reinterpret_cast<const char *>(r.payload.data()));
    }
}

int cmd_client(const Args &a) {
    if (a.uri.empty() || a.rest.empty()) return usage("client needs --uri and a command");
    const std::string &cmd = a.rest[0];
    std::optional<Bytes> body;
    if (cmd == "post-readings" && !(body = fixture("readings"))) return 1;
    if (cmd == "put-config" && !(body = fixture(a.rest.size() > 1 ? a.rest[1] : "config-update"))) return 1;
    Context ctx = new_context();
    std::string why;
    std::unique_ptr<Client> c = Client::open(ctx.get(), a.uri, a.pki, a.timeout_ms, why);
    if (!c) {
        std::fprintf(stderr, "coap-device: %s\n", why.c_str());
        return 1;
    }
    if (cmd == "discover") {
        for (const std::string &l : c->discover()) std::printf("%s ", l.c_str());
        std::printf("\n");
        return 0;
    }
    if (cmd == "observe") {
        std::size_t n = a.count > 0 ? static_cast<std::size_t>(a.count) : 1;
        for (const Reply &r : c->observe("/3303/0", n, a.timeout_ms * static_cast<unsigned>(n), nullptr)) show(r);
        return 0;
    }
    Reply r;
    if (cmd == "get-readings") r = c->get("/3303/0", SENML_CBOR);
    else if (cmd == "get-config") r = c->get("/config", CBOR);
    else if (cmd == "post-readings") r = c->post("/3303/0", *body, SENML_CBOR);
    else if (cmd == "put-config") r = c->put("/config", *body, CBOR);
    else return usage("unknown client command");
    show(r);
    return r.code[0] == '2' ? 0 : 1;
}

int cmd_scenario(const Args &a) {
    if (a.uri.empty()) return usage("scenario needs --uri");
    const Transport *t = transport_by_scheme(a.uri);
    if (!t) return usage("unknown URI scheme");
    if (const char *skip = skip_reason(*t, a.pki)) {
        std::printf("SKIP %s: %s\n", t->id, skip);
        return 0;
    }
    Context ctx = new_context();
    std::string why;
    std::unique_ptr<Client> c = Client::open(ctx.get(), a.uri, a.pki, a.timeout_ms, why);
    if (!c) {
        std::printf("FAIL %s discover: %s\n", t->id, why.c_str());
        return 1;
    }
    return scenario_run(*c, t->id) ? 0 : 1;
}

// Its own server, on free ports, and its own client, in one libcoap context,
// over each transport.
int cmd_loopback(const Args &a) {
    std::vector<const Transport *> ts;
    if (!transport_list(a.transports, ts)) return usage();
    bool ok = true;
    for (const Transport *t : ts) {
        if (const char *skip = skip_reason(*t, a.pki)) {
            std::printf("SKIP %s: %s\n", t->id, skip);
            continue;
        }
        Server server;
        Context ctx = new_context();
        std::vector<std::string> uris;
        std::string why = "the server didn't start";
        std::unique_ptr<Client> c;
        if (server.start(ctx.get(), "127.0.0.1", 0, {t}, a.pki, uris, 0)) {
            c = Client::open(ctx.get(), uris[0], a.pki, a.timeout_ms, why);
        }
        if (!c) {
            std::printf("FAIL %s discover: %s\n", t->id, why.c_str());
            ok = false;
            continue;
        }
        ok = scenario_run(*c, t->id) && ok;
    }
    return ok ? 0 : 1;
}

// The load test against one server URI: a LOAD or SKIP line per phase; exit
// 0 when every phase passes.
int cmd_load(const Args &a) {
    if (a.uri.empty()) return usage("load needs --uri");
    const Transport *t = transport_by_scheme(a.uri);
    if (!t) return usage("unknown URI scheme");
    if (const char *skip = skip_reason(*t, a.pki)) {
        std::printf("SKIP %s: %s\n", t->id, skip);
        return 0;
    }
    LoadArgs l;
    l.uri = a.uri;
    l.pki = &a.pki;
    l.timeout_ms = a.timeout_ms;
    l.clients = a.clients;
    l.seconds = a.seconds;
    l.rate = a.rate;
    l.max_errors = a.max_errors / 100;
    l.mcast = a.mcast;
    l.mcast_if = a.mcast_if;
    l.pki_dir = a.pki_dir;
    std::string list = a.features;
    std::replace(list.begin(), list.end(), ' ', ',');
    std::stringstream ss(list);
    for (std::string f; std::getline(ss, f, ',');) {
        if (f.empty()) continue;
        const std::vector<std::string> &all = load_features();
        if (std::find(all.begin(), all.end(), f) == all.end()) {
            std::fprintf(stderr, "coap-device: unknown feature '%s' (con, non, observe, dedup, block, multicast, oscore)\n",
                         f.c_str());
            return 2;
        }
        l.features.insert(f);
    }
    return load_run(l, *t) ? 0 : 1;
}

} // namespace

int main(int argc, char **argv) {
    Args a;
    if (argc < 2 || !parse(argc, argv, a)) return usage();
    coap_startup();
    // libcoap's own log: warnings, or COAP_LOG_LEVEL (0-8, 7 for debug).
    const char *level = std::getenv("COAP_LOG_LEVEL");
    coap_set_log_level(level ? static_cast<coap_log_t>(std::atoi(level)) : COAP_LOG_WARN);
    coap_dtls_set_log_level(COAP_LOG_WARN);
    if (a.command.empty()) return usage("no command");
    if (a.command == "transports") {
        for (const Transport &t : transports()) {
            if (t.unsupported) std::printf("%s no %s\n", t.id, t.unsupported);
            else std::printf("%s yes\n", t.id);
        }
        return 0;
    }
    if (a.command == "capabilities") {
        std::fputs(CAPABILITIES, stdout);
        return 0;
    }
    if (a.command == "server") return cmd_server(a);
    if (a.command == "client") return cmd_client(a);
    if (a.command == "scenario") return cmd_scenario(a);
    if (a.command == "loopback") return cmd_loopback(a);
    if (a.command == "load") return cmd_load(a);
    return usage("unknown command");
}
