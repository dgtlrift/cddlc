package example.coap;

import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetSocketAddress;
import java.net.MulticastSocket;
import java.net.SocketTimeoutException;
import java.net.URI;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ThreadLocalRandom;
import java.util.concurrent.atomic.AtomicLong;
import java.util.concurrent.atomic.AtomicReference;
import java.util.concurrent.locks.LockSupport;

import org.eclipse.californium.core.CoapObserveRelation;
import org.eclipse.californium.core.coap.CoAP;
import org.eclipse.californium.core.coap.Message;
import org.eclipse.californium.core.coap.Request;
import org.eclipse.californium.core.coap.Response;
import org.eclipse.californium.core.network.serialization.UdpDataParser;
import org.eclipse.californium.core.network.serialization.UdpDataSerializer;
import org.eclipse.californium.elements.AddressEndpointContext;

import example.coap.model.DeviceConfig;
import example.coap.model.DeviceStats;
import example.coap.model.SenmlPack;

/**
 * The contract's load test (examples/coap/README.md), in phases. Each phase
 * prints one {@code LOAD <transport>/<phase>} line, or a {@code SKIP} line
 * when it doesn't apply:
 *
 * <ul>
 * <li>{@code <t>}: the request mix, confirmable (over TCP and TLS, which have
 * no message types, just the mix);
 * <li>{@code non}: the mix, non-confirmable (UDP, DTLS);
 * <li>{@code observe}: the mix, with every client also observing
 * {@code /3303/0}, the mix's POSTs making the notifications;
 * <li>{@code block}: a ~4 KB pack up (Block1) and down (Block2);
 * <li>{@code dedup}: confirmable POSTs sent twice with one Message ID (UDP);
 * the server's {@code /stats} must count each once;
 * <li>{@code multicast}: non-confirmable GETs to a group at a fixed rate (UDP),
 * each answered;
 * <li>{@code oscore}: the mix, OSCORE-protected, each client with its own
 * Sender ID (UDP), after a check that a wrong key is refused.
 * </ul>
 *
 * A phase runs when its feature is asked for ({@code --features}): run.sh
 * asks for those both this client and the server under test have.
 */
public final class LoadTest {
    /** One kind of request: what it sends, and what a good answer is. */
    private enum Op {
        GET_CONFIG, PUT_CONFIG, POST_READINGS, GET_READINGS, POST_LARGE, GET_LARGE
    }

    private static final Op[] MIX = {Op.GET_CONFIG, Op.PUT_CONFIG, Op.POST_READINGS, Op.GET_READINGS};
    private static final Op[] BLOCK = {Op.POST_LARGE, Op.GET_LARGE};

    /** Every feature a phase can be asked for. */
    public static final List<String> FEATURES = List.of("con", "non", "observe", "dedup", "block", "multicast", "oscore");

    /** What one client saw. */
    private static final class Tally {
        long requests, ok, errors, timeouts, notifications;
        long[] latencies = new long[1 << 16];
        int n;
        String firstError;

        void latency(long nanos) {
            if (n == latencies.length) latencies = Arrays.copyOf(latencies, n * 2);
            latencies[n++] = nanos;
        }

        synchronized void error(String why) {
            errors++;
            if (firstError == null) firstError = why;
        }
    }

    /** A phase's result: its LOAD or SKIP line, and whether it passes. */
    public record Result(String line, boolean pass) {}

    /** How a phase's clients are made: client {@code i}, 0-based. */
    private interface Clients {
        DeviceClient make(int i) throws Exception;
    }

    private final URI uri;
    private final Pki pki;
    private final int clients;
    private final double seconds;
    private final double rate;
    private final long timeoutMillis;
    private final Set<String> features;
    private final Oscore oscore;
    private final Multicast multicast;
    private final byte[] config = Senml.fixture("config-update");
    private final byte[] readings = Senml.fixture("readings");
    private final byte[] large = Senml.fixture("readings-large");

    public LoadTest(URI uri, Pki pki, int clients, double seconds, double rate, long timeoutMillis,
            Set<String> features, Oscore oscore, Multicast multicast) {
        this.uri = uri;
        this.pki = pki;
        this.clients = clients;
        this.seconds = seconds;
        this.rate = rate;
        this.timeoutMillis = timeoutMillis;
        this.features = features;
        this.oscore = oscore;
        this.multicast = multicast;
    }

    /** Every phase asked for, against the server at the URI, over transport {@code t}. */
    public List<Result> run(Transport t, double maxErrorRate) throws Exception {
        List<Result> out = new ArrayList<>();
        boolean udp = t == Transport.UDP;
        boolean datagram = udp || t == Transport.DTLS;
        String id = t.id;
        // The mix, confirmable: the baseline every server gets.
        out.add(mix(id, MIX, i -> new DeviceClient(uri, pki, timeoutMillis), false, maxErrorRate));
        if (features.contains("non")) {
            out.add(datagram
                    ? mix(id + "/non", MIX, i -> new DeviceClient(uri, pki, timeoutMillis, false, null), false, maxErrorRate)
                    : skip(id + "/non", "TCP has no message types (RFC 8323)"));
        }
        if (features.contains("observe")) {
            out.add(mix(id + "/observe", MIX, i -> new DeviceClient(uri, pki, timeoutMillis), true, maxErrorRate));
        }
        if (features.contains("block")) {
            // The large pack first, so a GET before any client's POST gets it.
            try (DeviceClient c = new DeviceClient(uri, pki, timeoutMillis)) {
                c.post("/3303/0", large, DeviceServer.SENML_CBOR);
            }
            out.add(mix(id + "/block", BLOCK, i -> new DeviceClient(uri, pki, timeoutMillis), false, maxErrorRate));
        }
        if (features.contains("dedup")) {
            out.add(udp ? dedup(id + "/dedup") : skip(id + "/dedup", "the load test sends duplicates over UDP only"));
        }
        if (features.contains("multicast")) {
            out.add(!udp ? skip(id + "/multicast", "multicast is UDP only")
                    : multicast == null ? skip(id + "/multicast", "no multicast group (--mcast GROUP:PORT --mcast-if IFACE)")
                    : multicast(id + "/multicast", maxErrorRate));
        }
        if (features.contains("oscore")) {
            out.add(!udp ? skip(id + "/oscore", "the load test uses OSCORE over UDP only")
                    : oscore == null ? skip(id + "/oscore", "no oscore.conf in --pki DIR (pki/make-pki.sh DIR oscore)")
                    : clients > oscore.clients() ? skip(id + "/oscore", "more clients than oscore.conf's " + oscore.clients())
                    : oscorePhase(id + "/oscore", maxErrorRate));
        }
        return out;
    }

    private static Result skip(String label, String why) {
        return new Result("SKIP " + label + ": " + why, true);
    }

    // ── The request mix, closed loop or at --rate ────────────────────────────

    private Result mix(String label, Op[] ops, Clients make, boolean observe, double maxErrorRate) throws Exception {
        List<Tally> tallies = new ArrayList<>();
        List<Thread> threads = new ArrayList<>();
        CountDownLatch ready = new CountDownLatch(clients);
        CountDownLatch go = new CountDownLatch(1);
        AtomicReference<String> setupError = new AtomicReference<>();
        long[] window = new long[2];
        CountDownLatch done = new CountDownLatch(clients);
        for (int i = 0; i < clients; i++) {
            Tally t = new Tally();
            tallies.add(t);
            int index = i;
            Thread th = new Thread(() -> {
                CoapObserveRelation rel = null;
                try (DeviceClient c = make.make(index)) {
                    // Connect (and handshake) before the clock starts: a GET, untimed.
                    c.get("/config", DeviceServer.CBOR);
                    if (observe) rel = c.observeAll("/3303/0", r -> notification(t, r));
                    ready.countDown();
                    go.await();
                    loop(c, t, index, window, ops);
                    if (rel != null) {
                        // The last POSTs' notifications, then deregister.
                        Thread.sleep(300);
                        rel.proactiveCancel();
                        Thread.sleep(100);
                    }
                } catch (Exception e) {
                    setupError.compareAndSet(null, e.getClass().getSimpleName() + ": " + e.getMessage());
                    ready.countDown();
                } finally {
                    done.countDown();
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
        double elapsed = Math.max(1e-9, (window[1] - window[0]) / 1e9);

        long requests = 0, ok = 0, errors = 0, timeouts = 0, notes = 0;
        boolean everyObserverNotified = true;
        int n = 0;
        String firstError = setupError.get();
        for (Tally t : tallies) {
            requests += t.requests;
            ok += t.ok;
            errors += t.errors;
            timeouts += t.timeouts;
            notes += t.notifications;
            // The registration's response, and at least one change.
            everyObserverNotified &= !observe || t.notifications >= 2;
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
        boolean pass = requests > 0 && setupError.get() == null && errorRate <= maxErrorRate && everyObserverNotified;
        if (observe && !everyObserverNotified && firstError == null) firstError = "an observer got no notification";
        String line = String.format(Locale.ROOT,
                "LOAD %s clients=%d seconds=%.1f requests=%d ok=%d errors=%d timeouts=%d rps=%.1f "
                        + "p50_ms=%.2f p90_ms=%.2f p99_ms=%.2f max_ms=%.2f",
                label, clients, elapsed, requests, ok, errors, timeouts, requests / elapsed,
                pct(all, 0.50), pct(all, 0.90), pct(all, 0.99), all.length == 0 ? 0 : all[all.length - 1] / 1e6);
        if (observe) line += String.format(Locale.ROOT, " notifications=%d nps=%.1f", notes, notes / elapsed);
        if (firstError != null) line += " first_error=\"" + firstError.replace('"', '\'') + "\"";
        return new Result(line, pass);
    }

    /** A notification must be a 2.05 with a pack that decodes. */
    private static void notification(Tally t, DeviceClient.Reply r) {
        synchronized (t) {
            t.notifications++;
        }
        try {
            if (!r.code().equals("2.05")) t.error("notification: expected 2.05, got " + r.code());
            else SenmlPack.decode(r.payload());
        } catch (IllegalArgumentException e) {
            t.error("notification: " + e.getMessage());
        }
    }

    private static double pct(long[] sorted, double p) {
        if (sorted.length == 0) return 0;
        int i = (int) Math.ceil(p * sorted.length) - 1;
        return sorted[Math.max(0, Math.min(sorted.length - 1, i))] / 1e6;
    }

    private void loop(DeviceClient c, Tally t, int index, long[] window, Op[] ops) {
        // With a rate, client i sends at start + (i + k * clients) * interval.
        double interval = rate > 0 ? 1e9 * clients / rate : 0;
        long next = window[0] + (long) (interval * index / clients);
        int op = index % ops.length;
        while (true) {
            long now = System.nanoTime();
            if (now >= window[1]) return;
            if (interval > 0 && now < next) {
                LockSupport.parkNanos(next - now);
                continue;
            }
            next += (long) interval;
            Op o = ops[op];
            op = (op + 1) % ops.length;
            long t0 = System.nanoTime();
            DeviceClient.Reply r;
            try {
                r = switch (o) {
                    case GET_CONFIG -> c.get("/config", DeviceServer.CBOR);
                    case PUT_CONFIG -> c.put("/config", config, DeviceServer.CBOR);
                    case POST_READINGS -> c.post("/3303/0", readings, DeviceServer.SENML_CBOR);
                    case GET_READINGS -> c.get("/3303/0", DeviceServer.SENML_CBOR);
                    case POST_LARGE -> c.post("/3303/0", large, DeviceServer.SENML_CBOR);
                    case GET_LARGE -> c.get("/3303/0", DeviceServer.SENML_CBOR);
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
    private String check(Op o, DeviceClient.Reply r) {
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
                case GET_LARGE -> {
                    // Every client posts the same large pack, so that's what comes back.
                    if (!r.code().equals("2.05")) return "expected 2.05, got " + r.code();
                    if (!Arrays.equals(r.payload(), large)) {
                        return "expected the large pack (" + large.length + " bytes), got " + r.payload().length + " bytes";
                    }
                }
                case PUT_CONFIG, POST_READINGS, POST_LARGE -> {
                    if (!r.code().equals("2.04")) return "expected 2.04, got " + r.code() + " " + r.text();
                }
            }
        } catch (IllegalArgumentException e) {
            return e.getMessage();
        }
        return null;
    }

    // ── Duplicates: one Message ID, sent twice ───────────────────────────────

    private long posts() throws Exception {
        try (DeviceClient c = new DeviceClient(uri, pki, timeoutMillis)) {
            DeviceClient.Reply r = c.get("/stats", DeviceServer.CBOR);
            if (!r.code().equals("2.05")) throw new IllegalStateException("GET /stats: " + r.code());
            return DeviceStats.decode(r.payload()).posts();
        }
    }

    private static byte[] post(InetSocketAddress to, int mid, byte[] token, byte[] payload) {
        Request req = Request.newPost();
        req.setMID(mid);
        req.setToken(token);
        req.getOptions().addUriPath("3303").addUriPath("0").setContentFormat(DeviceServer.SENML_CBOR);
        req.setPayload(payload);
        req.setDestinationContext(new AddressEndpointContext(to));
        return new UdpDataSerializer().serializeRequest(req).getBytes();
    }

    /**
     * Confirmable POSTs, each datagram sent twice, as a network that
     * duplicates would. The server must process each once (RFC 7252 §4.5) and
     * answer both copies.
     */
    private Result dedup(String label) throws Exception {
        int pairs = (int) Math.max(20, Math.min(500, seconds * 20));
        InetSocketAddress to = new InetSocketAddress(uri.getHost(), uri.getPort());
        long before = posts();
        long answered = 0, both = 0, identical = 0;
        String firstError = null;
        UdpDataParser parser = new UdpDataParser();
        long t0 = System.nanoTime();
        try (DatagramSocket sock = dedupSocket()) {
            sock.setSoTimeout((int) Math.min(timeoutMillis, 2000));
            int mid = ThreadLocalRandom.current().nextInt(0x10000);
            for (int i = 0; i < pairs; i++) {
                mid = (mid + 1) & 0xffff;
                byte[] token = new byte[4];
                ThreadLocalRandom.current().nextBytes(token);
                byte[] dgram = post(to, mid, token, readings);
                sock.send(new DatagramPacket(dgram, dgram.length, to));
                sock.send(new DatagramPacket(dgram, dgram.length, to));
                List<byte[]> got = new ArrayList<>();
                byte[] buf = new byte[2048];
                sock.setSoTimeout((int) Math.min(timeoutMillis, 2000));
                while (got.size() < 2) {
                    DatagramPacket p = new DatagramPacket(buf, buf.length);
                    try {
                        sock.receive(p);
                    } catch (SocketTimeoutException e) {
                        break;
                    }
                    // A server may answer the copy too (with the same ACK) or
                    // not, if it came while the first was being processed:
                    // either is right (RFC 7252 §4.5), so don't wait long.
                    sock.setSoTimeout(100);
                    byte[] b = Arrays.copyOf(p.getData(), p.getLength());
                    Message m = parser.parseMessage(b);
                    if (m.getMID() != mid) continue;
                    if (!(m instanceof Response r) || r.getCode() != CoAP.ResponseCode.CHANGED) {
                        if (firstError == null) firstError = "expected 2.04, got " + m;
                        continue;
                    }
                    got.add(b);
                }
                if (!got.isEmpty()) answered++;
                if (got.size() == 2) {
                    both++;
                    if (Arrays.equals(got.get(0), got.get(1))) identical++;
                }
            }
        }
        double elapsed = (System.nanoTime() - t0) / 1e9;
        long processed = posts() - before;
        long errors = Math.abs(processed - pairs) + (pairs - answered);
        if (processed != pairs && firstError == null) {
            firstError = "the server processed " + processed + " POSTs for " + pairs + " (each sent twice)";
        }
        String line = String.format(Locale.ROOT,
                "LOAD %s duplicates=%d processed=%d answered=%d answered_twice=%d identical=%d errors=%d seconds=%.1f",
                label, pairs, processed, answered, both, identical, errors, elapsed);
        if (firstError != null) line += " first_error=\"" + firstError.replace('"', '\'') + "\"";
        return new Result(line, errors == 0);
    }

    /**
     * The dedup phase's socket, on a random port from 20000 to 32767: outside
     * the ephemeral ports (Linux 32768 to 60999, macOS from 49152), so no
     * earlier client of this run can have just used it. A server keeps each
     * exchange by address and Message ID for EXCHANGE_LIFETIME (247 s); a
     * reused port whose Message IDs it has seen gets the old answers, and the
     * POSTs aren't processed.
     */
    static DatagramSocket dedupSocket() throws java.net.SocketException {
        java.net.SocketException last = null;
        for (int i = 0; i < 50; i++) {
            try {
                return new DatagramSocket(20000 + ThreadLocalRandom.current().nextInt(12768));
            } catch (java.net.BindException e) {
                last = e;
            }
        }
        throw last;
    }

    // ── Multicast: GETs to a group, at a fixed rate ──────────────────────────

    private Result multicast(String label, double maxErrorRate) throws Exception {
        // A modest pace, whatever --rate says: multicast reaches every host
        // on the link.
        double pace = 50;
        long requests = 0;
        Map<String, AtomicLong> answers = new ConcurrentHashMap<>();
        AtomicLong responses = new AtomicLong(), errors = new AtomicLong();
        AtomicReference<String> firstError = new AtomicReference<>();
        UdpDataParser parser = new UdpDataParser();
        try (MulticastSocket sock = new MulticastSocket(0)) {
            if (multicast.iface() != null) sock.setNetworkInterface(multicast.iface());
            sock.setTimeToLive(1);
            sock.setSoTimeout(200);
            long end = System.nanoTime() + (long) (seconds * 1e9);
            Thread rx = new Thread(() -> {
                byte[] buf = new byte[2048];
                while (!Thread.currentThread().isInterrupted()) {
                    DatagramPacket p = new DatagramPacket(buf, buf.length);
                    try {
                        sock.receive(p);
                    } catch (SocketTimeoutException e) {
                        continue;
                    } catch (Exception e) {
                        return;
                    }
                    try {
                        Message m = parser.parseMessage(Arrays.copyOf(p.getData(), p.getLength()));
                        AtomicLong slot = answers.get(m.getTokenString());
                        if (slot == null || !(m instanceof Response r)) continue;
                        responses.incrementAndGet();
                        slot.incrementAndGet();
                        if (r.getCode() != CoAP.ResponseCode.CONTENT) throw new IllegalArgumentException("expected 2.05, got " + r.getCode());
                        DeviceConfig.decode(r.getPayload());
                    } catch (Exception e) {
                        errors.incrementAndGet();
                        firstError.compareAndSet(null, e.getMessage());
                    }
                }
            }, "multicast-rx");
            rx.start();
            long next = System.nanoTime();
            int mid = ThreadLocalRandom.current().nextInt(0x10000);
            while (System.nanoTime() < end) {
                Request req = Request.newGet();
                req.setType(CoAP.Type.NON);
                mid = (mid + 1) & 0xffff;
                req.setMID(mid);
                byte[] token = new byte[6];
                ThreadLocalRandom.current().nextBytes(token);
                req.setToken(token);
                req.getOptions().addUriPath("config").setAccept(DeviceServer.CBOR);
                req.setDestinationContext(new AddressEndpointContext(multicast.group()));
                byte[] b = new UdpDataSerializer().serializeRequest(req).getBytes();
                answers.put(req.getTokenString(), new AtomicLong());
                sock.send(new DatagramPacket(b, b.length, multicast.group()));
                requests++;
                next += (long) (1e9 / pace);
                LockSupport.parkNanos(Math.max(0, next - System.nanoTime()));
            }
            // A server waits a random leisure, up to 5 s by default, before it
            // answers a multicast request (RFC 7252 §8.2).
            Thread.sleep(5500);
            rx.interrupt();
            rx.join(1000);
        }
        long answered = answers.values().stream().filter(a -> a.get() > 0).count();
        double missing = requests == 0 ? 1 : 1 - (double) answered / requests;
        boolean pass = requests > 0 && errors.get() == 0 && missing <= maxErrorRate;
        String line = String.format(Locale.ROOT,
                "LOAD %s group=%s requests=%d answered=%d responses=%d errors=%d timeouts=%d rps=%.1f seconds=%.1f",
                label, multicast.group(), requests, answered, responses.get(), errors.get(), requests - answered,
                pace, seconds);
        if (firstError.get() != null) line += " first_error=\"" + firstError.get().replace('"', '\'') + "\"";
        return new Result(line, pass);
    }

    // ── OSCORE ───────────────────────────────────────────────────────────────

    /**
     * First, a client whose key is wrong must be refused: a 4.xx, or no answer
     * at all, since RFC 8613 §8.2 says a server that can't decrypt a request
     * "MUST stop processing" it and only "MAY" answer 4.00. Then the mix,
     * every request and response protected, client i with Sender ID i+1.
     */
    private Result oscorePhase(String label, double maxErrorRate) throws Exception {
        String base = uri.toString();
        String refused;
        try (DeviceClient bad = new DeviceClient(uri, pki, 3000, true, oscore.clientDb(base, clients, true))) {
            DeviceClient.Reply r = bad.get("/config", DeviceServer.CBOR);
            refused = r.code().startsWith("4.") || r.code().equals("timeout") ? null
                    : "a request with a wrong OSCORE key got " + r.code() + ", not 4.xx or no answer";
        } catch (Exception e) {
            // Californium may refuse the unprotected error response itself.
            refused = null;
        }
        Result r = mix(label, MIX, i -> new DeviceClient(uri, pki, timeoutMillis, true, oscore.clientDb(base, i + 1, false)),
                false, maxErrorRate);
        if (refused == null) return r;
        return new Result(r.line() + " oscore_error=\"" + refused + "\"", false);
    }
}
