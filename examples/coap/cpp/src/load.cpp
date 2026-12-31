// The contract's load test (../README.md, "Load test"), in phases. Each phase
// prints one LOAD <transport>/<phase> line, or a SKIP line when it doesn't
// apply:
//
//   <t>      the request mix, confirmable (over TCP and TLS, which have no
//            message types, just the mix);
//   non      the mix, non-confirmable (UDP, DTLS);
//   observe  the mix, with every client also observing /3303/0, the mix's
//            POSTs making the notifications;
//   block    a ~4 KB pack up (Block1) and down (Block2).
//
//   dedup, multicast: in load_phases.cpp;
//   oscore   the mix, OSCORE-protected (RFC 8613), after a client with a
//            wrong key is refused.
//
// A phase runs when its feature is asked for (--features): run.sh asks for
// those both this client and the server under test have.
//
// The client is synchronous (client.cpp), so each load client is a thread
// with its own libcoap context and session.
#include <algorithm>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <mutex>
#include <thread>

#include "app.hpp"

namespace app {

namespace {

enum class Op { GetConfig, PutConfig, PostReadings, GetReadings, PostLarge, GetLarge };

const char *name(Op o) {
    switch (o) {
    case Op::GetConfig: return "GET_CONFIG";
    case Op::PutConfig: return "PUT_CONFIG";
    case Op::PostReadings: return "POST_READINGS";
    case Op::GetReadings: return "GET_READINGS";
    case Op::PostLarge: return "POST_LARGE";
    case Op::GetLarge: return "GET_LARGE";
    }
    return "?";
}

const std::vector<Op> MIX = {Op::GetConfig, Op::PutConfig, Op::PostReadings, Op::GetReadings};
const std::vector<Op> BLOCK = {Op::PostLarge, Op::GetLarge};

// What runs before a phase's clock starts gets this many tries, each on a new
// session (dgtlrift/cddlc#526).
constexpr int SETUP_TRIES = 3;

double now_s() {
    using namespace std::chrono;
    return duration<double>(steady_clock::now().time_since_epoch()).count();
}

// C++17 has no std::barrier: every thread waits until `count` have arrived.
class Barrier {
  public:
    explicit Barrier(int count) : count_(count) {}
    void arrive_and_wait() {
        std::unique_lock<std::mutex> lock(mu_);
        if (++arrived_ == count_) {
            cv_.notify_all();
            return;
        }
        cv_.wait(lock, [this] { return arrived_ >= count_; });
    }

  private:
    std::mutex mu_;
    std::condition_variable cv_;
    int count_, arrived_ = 0;
};

// What one client saw. Only its thread touches it until the phase ends:
// notifications arrive in that thread's coap_io_process.
struct Tally {
    unsigned long requests = 0, ok = 0, errors = 0, timeouts = 0, notified = 0;
    std::vector<double> latencies; // ms
    std::string first_error;

    void error(const std::string &why) {
        errors++;
        if (first_error.empty()) first_error = why;
    }
};

struct Bodies {
    Bytes config, readings, large;
};

struct Phase {
    const LoadArgs &a;
    const Bodies &b;
    const std::vector<Op> &ops;
    bool non, observe;
    const OscoreConf *osc = nullptr; // the oscore phase: client i has Sender ID i+1
};

Reply send(Client &c, Op o, const Bodies &b) {
    switch (o) {
    case Op::GetConfig: return c.get("/config", CBOR);
    case Op::PutConfig: return c.put("/config", b.config, CBOR);
    case Op::PostReadings: return c.post("/3303/0", b.readings, SENML_CBOR);
    case Op::PostLarge: return c.post("/3303/0", b.large, SENML_CBOR);
    case Op::GetReadings:
    case Op::GetLarge: return c.get("/3303/0", SENML_CBOR);
    }
    return Reply{"error", -1, {}};
}

// Empty when the response is what the contract says; else why not.
std::string check(Op o, const Reply &r, const Bodies &b) {
    const char *want = (o == Op::PutConfig || o == Op::PostReadings || o == Op::PostLarge) ? "2.04" : "2.05";
    if (r.code != want) return std::string("expected ") + want + ", got " + r.code;
    std::string why;
    if (o == Op::GetConfig) {
        coap_device::DeviceConfig config;
        decode_all(r.payload, config, why);
    } else if (o == Op::GetReadings) {
        coap_device::SenmlPack pack;
        decode_all(r.payload, pack, why);
    } else if (o == Op::GetLarge && r.payload != b.large) {
        // Every client posts the same large pack, so that's what comes back.
        why = "expected the large pack (" + std::to_string(b.large.size()) + " bytes), got " +
              std::to_string(r.payload.size()) + " bytes";
    }
    return why;
}

// A notification must be a 2.05 with a pack that decodes.
void notification(Tally &t, const Reply &r) {
    t.notified++;
    coap_device::SenmlPack pack;
    std::string why;
    if (r.code != "2.05") t.error("notification: expected 2.05, got " + r.code);
    else if (!decode_all(r.payload, pack, why)) t.error("notification: " + why);
}

// Client i's requests until `until`: closed loop, or with --rate at
// from + (i + k * clients) * interval.
void run_loop(const Phase &p, Client &c, int i, double from, double until, Tally &t) {
    double interval = p.a.rate > 0 ? p.a.clients / p.a.rate : 0;
    double next = from + interval * i / p.a.clients;
    std::size_t o = static_cast<std::size_t>(i) % p.ops.size();
    for (;;) {
        double now = now_s();
        if (now >= until) return;
        if (interval > 0 && now < next) {
            // Keep the session's I/O going while waiting (notifications).
            c.poll(static_cast<unsigned>((std::min(next, until) - now) * 1000) + 1);
            continue;
        }
        next += interval;
        Op which = p.ops[o];
        o = (o + 1) % p.ops.size();
        double t0 = now_s();
        Reply r = send(c, which, p.b);
        double latency = (now_s() - t0) * 1000;
        t.requests++;
        if (r.code == "timeout") {
            t.timeouts++;
        } else if (std::string why = r.code == "error" ? "can't send the request" : check(which, r, p.b);
                   !why.empty()) {
            t.error(std::string(name(which)) + ": " + why);
        } else {
            t.ok++;
            t.latencies.push_back(latency);
        }
    }
}

// Client i's setup: a session, an untimed GET (confirmable whatever the
// phase, so a lost datagram is sent again) and, observing, the registration.
// Nothing, with `why`, if it fails. A retry's OSCORE context starts 5,000
// sequence numbers on, past what the last one used, so its first request
// isn't taken for a replay.
std::unique_ptr<Client> setup(const Phase &p, coap_context_t *ctx, int i, int attempt, Tally &t, std::string &why) {
    coap_oscore_conf_t *osc = p.osc ? p.osc->client(i + 1, false, 5000u * static_cast<unsigned>(attempt - 1)) : nullptr;
    std::unique_ptr<Client> c = Client::open(ctx, p.a.uri, *p.a.pki, p.a.timeout_ms, why, osc);
    if (!c) return nullptr;
    Reply r = c->get("/config", CBOR);
    if (r.code != "2.05") {
        why = "setup GET /config: " + r.code;
        return nullptr;
    }
    c->set_non(p.non);
    if (p.observe && !c->observe_start("/3303/0", [&t](const Reply &n) { notification(t, n); })) {
        why = "can't observe /3303/0";
        return nullptr;
    }
    return c;
}

double pct(const std::vector<double> &sorted, double p) {
    if (sorted.empty()) return 0;
    std::size_t i = static_cast<std::size_t>(std::ceil(p * static_cast<double>(sorted.size())));
    return sorted[std::min(i ? i - 1 : 0, sorted.size() - 1)];
}

// One phase: the clients, each sending ops in turn. Prints its line; true
// when it passes. note, when it's set, goes on the line and fails the phase.
bool mix(const Phase &p, const std::string &label, const std::string &note = {}) {
    int n = p.a.clients;
    std::vector<Tally> tallies(static_cast<std::size_t>(n));
    std::vector<std::string> setup_errors(static_cast<std::size_t>(n));
    Barrier ready(n + 1), go(n + 1);
    double from = 0, until = 0; // set between the two barriers
    std::vector<std::thread> threads;
    for (int i = 0; i < n; i++) {
        threads.emplace_back([&, i] {
            Tally &t = tallies[i];
            std::string &why = setup_errors[i];
            // Declared in this order so the client goes before its context.
            Context ctx;
            std::unique_ptr<Client> c;
            for (int attempt = 1; attempt <= SETUP_TRIES && !c; attempt++) {
                c.reset();
                ctx = new_context();
                why.clear();
                if (ctx) c = setup(p, ctx.get(), i, attempt, t, why);
                else why = "can't make a libcoap context";
                if (!c) {
                    std::fprintf(stderr, "SETUP %s client %d, try %d of %d: %s\n", label.c_str(), i, attempt,
                                 SETUP_TRIES, why.c_str());
                }
            }
            if (c) why.clear();
            ready.arrive_and_wait();
            go.arrive_and_wait();
            if (!c) return;
            run_loop(p, *c, i, from, until, t);
            if (p.observe) {
                // The last POSTs' notifications, then deregister.
                c->poll(300);
                c->observe_stop();
            }
        });
    }
    ready.arrive_and_wait();
    from = now_s();
    until = from + p.a.seconds;
    go.arrive_and_wait();
    for (std::thread &th : threads) th.join();
    double elapsed = std::max(1e-9, until - from);

    unsigned long requests = 0, ok = 0, errors = 0, timeouts = 0, notes = 0;
    bool every_observer_notified = true;
    std::vector<double> all;
    std::string setup_error, first_error;
    for (int i = 0; i < n; i++) {
        const Tally &t = tallies[i];
        if (setup_error.empty()) setup_error = setup_errors[i];
        requests += t.requests;
        ok += t.ok;
        errors += t.errors;
        timeouts += t.timeouts;
        notes += t.notified;
        // The registration's response, and at least one change.
        if (p.observe && t.notified < 2) every_observer_notified = false;
        all.insert(all.end(), t.latencies.begin(), t.latencies.end());
        if (first_error.empty()) first_error = t.first_error;
    }
    if (!setup_error.empty()) first_error = setup_error;
    std::sort(all.begin(), all.end());
    double error_rate = requests ? static_cast<double>(errors + timeouts) / static_cast<double>(requests) : 1.0;
    bool pass = requests > 0 && setup_error.empty() && error_rate <= p.a.max_errors && every_observer_notified;
    if (p.observe && !every_observer_notified && first_error.empty()) first_error = "an observer got no notification";

    std::printf("LOAD %s clients=%d seconds=%.1f requests=%lu ok=%lu errors=%lu timeouts=%lu rps=%.1f "
                "p50_ms=%.2f p90_ms=%.2f p99_ms=%.2f max_ms=%.2f",
                label.c_str(), n, elapsed, requests, ok, errors, timeouts, static_cast<double>(requests) / elapsed,
                pct(all, 0.50), pct(all, 0.90), pct(all, 0.99), all.empty() ? 0.0 : all.back());
    if (p.observe) std::printf(" notifications=%lu nps=%.1f", notes, static_cast<double>(notes) / elapsed);
    if (!first_error.empty()) {
        std::replace(first_error.begin(), first_error.end(), '"', '\'');
        std::printf(" first_error=\"%s\"", first_error.c_str());
    }
    if (!note.empty()) {
        std::printf(" %s", note.c_str());
        pass = false;
    }
    std::printf(" result=%s\n", pass ? "PASS" : "FAIL");
    std::fflush(stdout);
    return pass;
}

// First, a client whose key is wrong must be refused: a 4.xx, or no answer
// (RFC 8613 §8.2: a server that can't decrypt a request "MUST stop
// processing" it and only "MAY" answer). Then the mix, every request and
// response protected, client i with Sender ID i+1.
bool oscore_phase(const LoadArgs &a, const Bodies &b, const std::string &label, const OscoreConf &osc) {
    // A Sender ID of its own: a mix client's context, made in the same
    // second, would start at the same sequence number, and the server could
    // take it for a replay.
    int bad_id = a.clients < osc.clients ? a.clients + 1 : a.clients;
    std::string why, note;
    Context ctx = new_context();
    std::unique_ptr<Client> c = ctx ? Client::open(ctx.get(), a.uri, *a.pki, 3000, why, osc.client(bad_id, true))
                                    : nullptr;
    if (c) {
        Reply r = c->get("/config", CBOR);
        if (!(r.code[0] == '4' || r.code == "timeout" || r.code == "error")) {
            note = "oscore_error=\"a request with a wrong OSCORE key got " + r.code + ", not 4.xx or no answer\"";
        }
    }
    c.reset();
    Phase p{a, b, MIX, false, false, &osc};
    return mix(p, label, note);
}

void skip(const std::string &label, const char *why) {
    std::printf("SKIP %s: %s\n", label.c_str(), why);
    std::fflush(stdout);
}

// The large pack, POSTed once before /block, so a GET before any client's
// POST gets it. Empty when it's answered 2.04; else what came back.
std::string post_large(const LoadArgs &a, const Bodies &b, const std::string &label) {
    std::string why;
    for (int attempt = 1; attempt <= SETUP_TRIES; attempt++) {
        Context ctx = new_context();
        std::unique_ptr<Client> c = ctx ? Client::open(ctx.get(), a.uri, *a.pki, a.timeout_ms, why) : nullptr;
        if (c) {
            Reply r = c->post("/3303/0", b.large, SENML_CBOR);
            if (r.code == "2.04") return {};
            why = r.code;
        }
        std::fprintf(stderr, "SETUP %s, try %d of %d: the large pack's POST got %s\n", label.c_str(), attempt,
                     SETUP_TRIES, why.c_str());
    }
    return why;
}

} // namespace

const std::vector<std::string> &load_features() {
    static const std::vector<std::string> all = {"con", "non", "observe", "dedup", "block", "multicast", "oscore"};
    return all;
}

bool load_run(const LoadArgs &a, const Transport &t) {
    std::optional<Bytes> config = fixture("config-update"), readings = fixture("readings"),
                         large = fixture("readings-large");
    if (!config || !readings || !large) return false;
    Bodies b{*config, *readings, *large};
    auto has = [&](const char *f) { return a.features.count(f) > 0; };
    std::string id = t.id;
    bool datagram = id == "udp" || id == "dtls";

    // The mix, confirmable: the baseline every server gets.
    bool ok = mix(Phase{a, b, MIX, false, false}, id);
    if (has("non")) {
        if (datagram) ok = mix(Phase{a, b, MIX, true, false}, id + "/non") && ok;
        else skip(id + "/non", "TCP has no message types (RFC 8323)");
    }
    if (has("observe")) ok = mix(Phase{a, b, MIX, false, true}, id + "/observe") && ok;
    if (has("block")) {
        std::string label = id + "/block";
        if (std::string why = post_large(a, b, label); why.empty()) {
            ok = mix(Phase{a, b, BLOCK, false, false}, label) && ok;
        } else {
            std::printf("LOAD %s first_error=\"the large pack's first POST (%d tries): expected 2.04, got %s\" "
                        "result=FAIL\n",
                        label.c_str(), SETUP_TRIES, why.c_str());
            std::fflush(stdout);
            ok = false;
        }
    }
    bool udp = id == "udp";
    if (has("dedup")) {
        if (udp) ok = dedup_phase(a, id + "/dedup", b.readings) && ok;
        else skip(id + "/dedup", "the load test sends duplicates over UDP only");
    }
    if (has("multicast")) {
        if (!udp) skip(id + "/multicast", "multicast is UDP only");
        else if (a.mcast.empty()) skip(id + "/multicast", "no multicast group (--mcast GROUP:PORT --mcast-if IFACE)");
        else ok = multicast_phase(a, id + "/multicast") && ok;
    }
    if (has("oscore")) {
        std::string label = id + "/oscore";
        std::optional<OscoreConf> osc = OscoreConf::read(a.pki_dir);
        if (!udp) {
            skip(label, "the load test uses OSCORE over UDP only");
        } else if (!osc) {
            skip(label, "no oscore.conf in --pki DIR (pki/make-pki.sh DIR oscore)");
        } else if (a.clients > osc->clients) {
            std::string why = "more clients than oscore.conf's " + std::to_string(osc->clients);
            skip(label, why.c_str());
        } else {
            ok = oscore_phase(a, b, label, *osc) && ok;
        }
    }
    return ok;
}

} // namespace app
