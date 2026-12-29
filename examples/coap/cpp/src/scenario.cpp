// The contract's scenario (examples/coap/README.md), against one server. Each
// step prints one line: PASS <transport> <step>, or FAIL with why.
#include <cstdio>

#include "app.hpp"

namespace app {

namespace {

// A step's outcome: empty when it passed, else what was expected and what came back.
using Why = std::string;

Why expect(const char *what, const Reply &r) {
    if (r.code == what) return {};
    Why why = std::string("expected ") + what + ", got " + r.code;
    if (r.code[0] == '4' && !r.payload.empty()) why += " (" + std::string(r.payload.begin(), r.payload.end()) + ")";
    return why;
}

Why same_bytes(const char *what, const Bytes &want, const Bytes &got) {
    if (want == got) return {};
    return std::string("expected ") + what + hex(want) + ", got " + hex(got);
}

Why no_fixture(const char *name) {
    return std::string("no fixture ") + name;
}

struct Scenario {
    Client &c;
    std::string label;
    int failed = 0;

    template <class F> void step(const char *name, F fn) {
        Why why = fn();
        if (why.empty()) {
            std::printf("PASS %s %s\n", label.c_str(), name);
        } else {
            failed++;
            std::printf("FAIL %s %s: %s\n", label.c_str(), name, why.c_str());
        }
        std::fflush(stdout);
    }

    Why discover() {
        std::vector<std::string> links = c.discover();
        for (const char *want : {"/3303/0", "/config"}) {
            if (std::find(links.begin(), links.end(), want) == links.end()) {
                std::string got;
                for (const std::string &l : links) got += (got.empty() ? "" : " ") + l;
                return std::string("expected ") + want + " in /.well-known/core, got [" + got + "]";
            }
        }
        return {};
    }

    // GET /config: the fixture's bytes, and a configuration that decodes.
    Why config_is(const char *name) {
        std::optional<Bytes> want = fixture(name);
        if (!want) return no_fixture(name);
        Reply get = c.get("/config", CBOR);
        if (Why why = expect("2.05", get); !why.empty()) return why;
        if (get.format != CBOR) return "expected Content-Format 60, got " + std::to_string(get.format);
        if (Why why = same_bytes("", *want, get.payload); !why.empty()) return why;
        coap_device::DeviceConfig config;
        Why why;
        decode_all(get.payload, config, why);
        return why;
    }

    // PUT a fixture with a Content-Format, expecting `code`; then GET: `after`.
    Why put_config(const char *name, int format, const char *code, const char *after) {
        std::optional<Bytes> body = fixture(name);
        if (!body) return no_fixture(name);
        if (Why why = expect(code, c.put("/config", *body, format)); !why.empty()) return why;
        return config_is(after);
    }

    // POST the readings fixture, then GET: the same pack, byte for byte.
    Why post_readings() {
        std::optional<Bytes> want = fixture("readings");
        if (!want) return no_fixture("readings");
        if (Why why = expect("2.04", c.post("/3303/0", *want, SENML_CBOR)); !why.empty()) return why;
        Reply get = c.get("/3303/0", SENML_CBOR);
        if (Why why = expect("2.05", get); !why.empty()) return why;
        if (get.format != SENML_CBOR) return "expected Content-Format 112, got " + std::to_string(get.format);
        return same_bytes("", *want, get.payload);
    }

    // Observe, then POST the readings fixture after each notification but the
    // last: three notifications, each a pack that decodes, the last the
    // fixture's bytes.
    Why observe() {
        std::optional<Bytes> want = fixture("readings");
        if (!want) return no_fixture("readings");
        std::vector<Reply> got = c.observe("/3303/0", 3, 15000, [&] { c.post("/3303/0", *want, SENML_CBOR); });
        if (got.size() < 3) return "expected 3 notifications, got " + std::to_string(got.size());
        for (const Reply &r : got) {
            if (Why why = expect("2.05", r); !why.empty()) return why;
            coap_device::SenmlPack pack;
            if (Why why; !decode_all(r.payload, pack, why)) return why;
        }
        return same_bytes("the last notification ", *want, got[2].payload);
    }
};

} // namespace

bool scenario_run(Client &c, const std::string &label) {
    Scenario s{c, label};
    s.step("discover", [&] { return s.discover(); });
    s.step("put-config default", [&] { return s.put_config("config-default", CBOR, "2.04", "config-default"); });
    s.step("put-config update", [&] { return s.put_config("config-update", CBOR, "2.04", "config-update"); });
    // interval 7200 breaks `.le 3600`: 4.00, and the configuration stays as it was.
    s.step("put-config constraint", [&] { return s.put_config("config-invalid", CBOR, "4.00", "config-update"); });
    // CBOR sent as text/plain: 4.15, unchanged.
    s.step("put-config content-format",
           [&] { return s.put_config("config-default", TEXT_PLAIN, "4.15", "config-update"); });
    s.step("post-readings", [&] { return s.post_readings(); });
    s.step("observe", [&] { return s.observe(); });
    return s.failed == 0;
}

} // namespace app
