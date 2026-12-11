package example.coap;

import java.net.URI;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.atomic.AtomicReference;

import example.coap.model.DeviceConfig;
import example.coap.model.SenmlPack;

/**
 * The contract's load test (examples/coap/README.md): {@code clients}
 * concurrent clients, each with its own endpoint (so its own DTLS or TLS
 * session), send the request mix to one server for {@code seconds}, and every
 * response is checked: its code, and its CBOR payload decoded with the
 * generated types.
 *
 * <p>Each client sends its next request when the last one is answered (a closed
 * loop), or, with {@code rate}, at a fixed pace that adds up to that many
 * requests per second across all clients (an open loop).
 */
public final class LoadTest {
    /** One kind of request in the mix: what it sends, and what a good answer is. */
    private enum Op {
        GET_CONFIG, PUT_CONFIG, POST_READINGS, GET_READINGS
    }

    private static final Op[] MIX = Op.values();

    /** What one client saw. */
    private static final class Tally {
        long requests, ok, errors, timeouts;
        long[] latencies = new long[1 << 16];
        int n;
        String firstError;

        void latency(long nanos) {
            if (n == latencies.length) latencies = Arrays.copyOf(latencies, n * 2);
            latencies[n++] = nanos;
        }

        void error(String why) {
            errors++;
            if (firstError == null) firstError = why;
        }
    }

    private final URI uri;
    private final Pki pki;
    private final int clients;
    private final double seconds;
    private final double rate;
    private final long timeoutMillis;

    public LoadTest(URI uri, Pki pki, int clients, double seconds, double rate, long timeoutMillis) {
        this.uri = uri;
        this.pki = pki;
        this.clients = clients;
        this.seconds = seconds;
        this.rate = rate;
        this.timeoutMillis = timeoutMillis;
    }

    /** The result, as the LOAD line and whether it passes. */
    public record Result(String line, boolean pass) {}

    public Result run(String label, double maxErrorRate) throws Exception {
        byte[] config = Senml.fixture("config-update");
        byte[] readings = Senml.fixture("readings");
        List<Tally> tallies = new ArrayList<>();
        List<Thread> threads = new ArrayList<>();
        CountDownLatch ready = new CountDownLatch(clients);
        AtomicReference<String> setupError = new AtomicReference<>();
        long[] window = new long[2]; // start and end, in nanoTime
        CountDownLatch go = new CountDownLatch(1);
        for (int i = 0; i < clients; i++) {
            Tally t = new Tally();
            tallies.add(t);
            int index = i;
            Thread th = new Thread(() -> {
                try (DeviceClient c = new DeviceClient(uri, pki, timeoutMillis)) {
                    // Connect (and handshake) before the clock starts: a
                    // GET each, untimed.
                    c.get("/config", DeviceServer.CBOR);
                    ready.countDown();
                    go.await();
                    loop(c, t, index, window, config, readings);
                } catch (Exception e) {
                    setupError.compareAndSet(null, e.getClass().getSimpleName() + ": " + e.getMessage());
                    ready.countDown();
                }
            }, "load-" + i);
            threads.add(th);
            th.start();
        }
        ready.await();
        window[0] = System.nanoTime();
        window[1] = window[0] + (long) (seconds * 1e9);
        go.countDown();
        for (Thread th : threads) th.join();
        double elapsed = Math.max(1e-9, (System.nanoTime() - window[0]) / 1e9);

        long requests = 0, ok = 0, errors = 0, timeouts = 0;
        int n = 0;
        String firstError = setupError.get();
        for (Tally t : tallies) {
            requests += t.requests;
            ok += t.ok;
            errors += t.errors;
            timeouts += t.timeouts;
            n += t.n;
            if (firstError == null) firstError = t.firstError;
        }
        long[] all = new long[n];
        int at = 0;
        for (Tally t : tallies) {
            System.arraycopy(t.latencies, 0, all, at, t.n);
            at += t.n;
        }
        Arrays.sort(all);
        double errorRate = requests == 0 ? 1 : (double) (errors + timeouts) / requests;
        boolean pass = requests > 0 && setupError.get() == null && errorRate <= maxErrorRate;
        String line = String.format(java.util.Locale.ROOT,
                "LOAD %s clients=%d seconds=%.1f requests=%d ok=%d errors=%d timeouts=%d rps=%.1f "
                        + "p50_ms=%.2f p90_ms=%.2f p99_ms=%.2f max_ms=%.2f",
                label, clients, elapsed, requests, ok, errors, timeouts, requests / elapsed,
                pct(all, 0.50), pct(all, 0.90), pct(all, 0.99), all.length == 0 ? 0 : all[all.length - 1] / 1e6);
        if (firstError != null) line += " first_error=\"" + firstError.replace('"', '\'') + "\"";
        return new Result(line, pass);
    }

    private static double pct(long[] sorted, double p) {
        if (sorted.length == 0) return 0;
        int i = (int) Math.ceil(p * sorted.length) - 1;
        return sorted[Math.max(0, Math.min(sorted.length - 1, i))] / 1e6;
    }

    private void loop(DeviceClient c, Tally t, int index, long[] window, byte[] config, byte[] readings) {
        // With a rate, client i sends at start + (i + k * clients) * interval.
        double interval = rate > 0 ? 1e9 * clients / rate : 0;
        long next = window[0] + (long) (interval * index / clients);
        int op = index % MIX.length;
        while (true) {
            long now = System.nanoTime();
            if (now >= window[1]) return;
            if (interval > 0 && now < next) {
                java.util.concurrent.locks.LockSupport.parkNanos(next - now);
                continue;
            }
            next += (long) interval;
            Op o = MIX[op];
            op = (op + 1) % MIX.length;
            long t0 = System.nanoTime();
            DeviceClient.Reply r;
            try {
                r = switch (o) {
                    case GET_CONFIG -> c.get("/config", DeviceServer.CBOR);
                    case PUT_CONFIG -> c.put("/config", config, DeviceServer.CBOR);
                    case POST_READINGS -> c.post("/3303/0", readings, DeviceServer.SENML_CBOR);
                    case GET_READINGS -> c.get("/3303/0", DeviceServer.SENML_CBOR);
                };
            } catch (Exception e) {
                t.requests++;
                t.error(o + ": " + e.getMessage());
                continue;
            }
            long latency = System.nanoTime() - t0;
            t.requests++;
            if (r.code().equals("timeout")) {
                t.timeouts++;
                continue;
            }
            String why = check(o, r);
            if (why == null) {
                t.ok++;
                t.latency(latency);
            } else {
                t.error(o + ": " + why);
            }
        }
    }

    /** Null when the response is what the contract says, or why not. */
    private static String check(Op o, DeviceClient.Reply r) {
        try {
            switch (o) {
                case GET_CONFIG -> {
                    if (!r.code().equals("2.05")) return "expected 2.05, got " + r.code();
                    DeviceConfig.decode(r.payload());
                }
                case GET_READINGS -> {
                    if (!r.code().equals("2.05")) return "expected 2.05, got " + r.code();
                    SenmlPack.decode(r.payload());
                }
                case PUT_CONFIG, POST_READINGS -> {
                    if (!r.code().equals("2.04")) return "expected 2.04, got " + r.code();
                }
            }
        } catch (IllegalArgumentException e) {
            return e.getMessage();
        }
        return null;
    }
}
