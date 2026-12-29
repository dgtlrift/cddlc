// The fixtures, the generated codec's allocator, and the libcoap helpers every
// part of the app uses.
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <iterator>
#include <new>

#include "app.hpp"

#ifndef COAP_FIXTURES_DIR
#define COAP_FIXTURES_DIR "../schema/fixtures"
#endif

namespace app {

std::optional<Bytes> fixture(const std::string &name) {
    const char *dir = std::getenv("COAP_FIXTURES");
    std::string path = std::string(dir && *dir ? dir : COAP_FIXTURES_DIR) + "/" + name + ".cbor";
    std::ifstream f(path, std::ios::binary);
    if (!f) {
        std::fprintf(stderr, "coap-device: no fixture %s\n", path.c_str());
        return std::nullopt;
    }
    return Bytes(std::istreambuf_iterator<char>(f), {});
}

std::string hex(const Bytes &b) {
    static const char digits[] = "0123456789abcdef";
    std::string out;
    out.reserve(b.size() * 2);
    for (uint8_t c : b) {
        out += digits[c >> 4];
        out += digits[c & 15];
    }
    return out;
}

const coap_device::Callbacks &callbacks() {
    static const coap_device::Callbacks cb = [] {
        coap_device::Callbacks c{};
        c.alloc = [](void *, std::size_t n) -> void * { return ::operator new(n, std::nothrow); };
        c.release = [](void *, void *p) { ::operator delete(p); };
        return c;
    }();
    return cb;
}

Context new_context() {
    Context ctx(coap_new_context(nullptr));
    if (!ctx) return ctx;
    coap_context_set_block_mode(ctx.get(), COAP_BLOCK_USE_LIBCOAP | COAP_BLOCK_SINGLE_BODY);
    // 512-byte blocks from the start: libcoap 4.3.5b answers a client that
    // asks for smaller blocks part-way through a transfer (RFC 7959 §2.4;
    // Californium does) with 4.00 (see ../c/src/main.c).
    coap_context_set_max_block_size(ctx.get(), 512);
    return ctx;
}

int option_uint(const coap_pdu_t *pdu, coap_option_num_t num) {
    coap_opt_iterator_t it;
    coap_opt_t *opt = coap_check_option(pdu, num, &it);
    if (!opt) return -1;
    return static_cast<int>(coap_decode_var_bytes(coap_opt_value(opt), coap_opt_length(opt)));
}

void add_option_uint(coap_pdu_t *pdu, coap_option_num_t num, unsigned value) {
    uint8_t buf[4];
    coap_add_option(pdu, num, coap_encode_var_safe(buf, sizeof buf, value), buf);
}

} // namespace app
