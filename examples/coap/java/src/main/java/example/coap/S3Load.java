package example.coap;

import java.net.URI;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

import example.coap.model.JobStatus;
import example.coap.model.JobStatusState;
import example.coap.model.ReadingAck;

/**
 * The load test's {@code /s3} phases (s3/README.md): clients post readings to a
 * gateway as fast as answers come back, and wait for the consumer's
 * {@code reading-ack} through the whole pipeline (gateway, S3 put,
 * notification, consumer, S3 put, notification, gateway).
 *
 * <ul>
 * <li>{@code s3/separate}: the ack in a separate response to the POST.
 * <li>{@code s3/observe}: 2.01 and a {@code job-status}, then the ack in a
 * notification of {@code /results/<id>}.
 * </ul>
 *
 * Besides the round trip, each line splits it at the consumer, using the ack's
 * {@code processed} time: {@code up} is client to consumer, {@code down}
 * consumer back to client. That needs the clocks to agree, as on one machine
 * or one cluster.
 */
final class S3Load {
    static final List<String> MODES = List.of("separate", "observe");

    private final URI uri;
    private final Pki pki;
    private final int clients;
    private final double seconds;
    private final long timeoutMillis;

    S3Load(URI uri, Pki pki, int clients, double seconds, long timeoutMillis) {
        this.uri = uri;
        this.pki = pki;
        this.clients = clients;
        this.seconds = seconds;
        this.timeoutMillis = timeoutMillis;
    }

    /** One client's counts and times, in nanoseconds. */
    private static final class Tally {
        long requests;
        long ok;
        long errors;
        long timeouts;
        String firstError;
        final List<long[]> times = new ArrayList<>(); // {total, up, down}
    }

    LoadTest.Result run(String mode, double maxErrorRate) throws Exception {
        byte[] readings = Senml.fixture("readings");
        long end = System.nanoTime() + (long) (seconds * 1e9);
        Tally[] tallies = new Tally[clients];
        Thread[] threads = new Thread[clients];
        for (int i = 0; i < clients; i++) {
            Tally t = tallies[i] = new Tally();
            threads[i] = new Thread(() -> {
                try (DeviceClient c = new DeviceClient(uri, pki, timeoutMillis)) {
                    while (System.nanoTime() < end) {
                        t.requests++;
                        long t0 = System.nanoTime();
                        long wall0 = System.currentTimeMillis();
                        String outcome;
                        try {
                            ReadingAck ack = mode.equals("observe") ? viaObserve(c, readings) : viaSeparate(c, readings);
                            long t1 = System.nanoTime();
                            long wall1 = System.currentTimeMillis();
                            t.ok++;
                            t.times.add(new long[] {t1 - t0, (ack.processed() - wall0) * 1_000_000L,
                                    (wall1 - ack.processed()) * 1_000_000L});
                            continue;
                        } catch (Timeout e) {
                            t.timeouts++;
                            outcome = e.getMessage();
                        } catch (Exception e) {
                            t.errors++;
                            outcome = e.getMessage();
                        }
                        if (t.firstError == null) t.firstError = outcome;
                    }
                } catch (Exception e) {
                    t.errors++;
                    if (t.firstError == null) t.firstError = e.toString();
                }
            }, "s3-client-" + i);
            threads[i].start();
        }
        for (Thread th : threads) th.join();

        long requests = 0;
        long ok = 0;
        long errors = 0;
        long timeouts = 0;
        String firstError = null;
        List<long[]> all = new ArrayList<>();
        for (Tally t : tallies) {
            requests += t.requests;
            ok += t.ok;
            errors += t.errors;
            timeouts += t.timeouts;
            if (firstError == null) firstError = t.firstError;
            all.addAll(t.times);
        }
        long[] total = all.stream().mapToLong(a -> a[0]).sorted().toArray();
        long[] up = all.stream().mapToLong(a -> a[1]).sorted().toArray();
        long[] down = all.stream().mapToLong(a -> a[2]).sorted().toArray();
        boolean pass = ok > 0 && (errors + timeouts) <= maxErrorRate * Math.max(1, requests);
        String line = String.format(
                "LOAD s3/%s clients=%d seconds=%.1f requests=%d ok=%d errors=%d timeouts=%d rps=%.1f"
                        + " p50_ms=%.2f p90_ms=%.2f p99_ms=%.2f max_ms=%.2f up_p50_ms=%.1f down_p50_ms=%.1f",
                mode, clients, seconds, requests, ok, errors, timeouts, ok / seconds,
                pct(total, 0.50), pct(total, 0.90), pct(total, 0.99), pct(total, 1.0), pct(up, 0.50), pct(down, 0.50));
        if (!pass && firstError != null) line += " first_error=\"" + firstError.replace('"', '\'') + "\"";
        return new LoadTest.Result(line, pass);
    }

    /** POST, and the ack comes in the (separate) response. */
    private ReadingAck viaSeparate(DeviceClient c, byte[] readings) throws Exception {
        DeviceClient.Reply r = c.post("/3303/0", readings, DeviceServer.SENML_CBOR);
        if (r.code().equals("timeout")) throw new Timeout("no response to POST");
        if (!r.code().equals("2.04")) throw new IllegalStateException("POST: " + r.code() + " " + r.text());
        return ReadingAck.decode(r.payload());
    }

    /** POST ?reply=observe, then observe /results/<id> until it's done. */
    private ReadingAck viaObserve(DeviceClient c, byte[] readings) throws Exception {
        DeviceClient.Reply r = c.post("/3303/0?reply=observe", readings, DeviceServer.SENML_CBOR);
        if (r.code().equals("timeout")) throw new Timeout("no response to POST");
        if (!r.code().equals("2.01")) throw new IllegalStateException("POST: " + r.code() + " " + r.text());
        String id = JobStatus.decode(r.payload()).id();
        CountDownLatch done = new CountDownLatch(1);
        AtomicReference<JobStatus> last = new AtomicReference<>();
        AtomicReference<String> error = new AtomicReference<>();
        var relation = c.observeAll("/results/" + id, n -> {
            if (!n.code().equals("2.05")) {
                error.compareAndSet(null, "notification " + n.code());
                done.countDown();
                return;
            }
            JobStatus s = JobStatus.decode(n.payload());
            if (s.state() != JobStatusState.PENDING) {
                last.set(s);
                done.countDown();
            }
        });
        try {
            if (!done.await(timeoutMillis, TimeUnit.MILLISECONDS)) throw new Timeout("no result for " + id);
        } finally {
            relation.proactiveCancel();
        }
        if (error.get() != null) throw new IllegalStateException(error.get());
        JobStatus s = last.get();
        if (s.state() == JobStatusState.FAILED) throw new IllegalStateException("failed: " + s.diagnostic());
        return s.ack();
    }

    private static final class Timeout extends Exception {
        Timeout(String why) {
            super(why);
        }
    }

    private static double pct(long[] sorted, double p) {
        if (sorted.length == 0) return 0;
        int i = (int) Math.ceil(p * sorted.length) - 1;
        return sorted[Math.max(0, Math.min(sorted.length - 1, i))] / 1e6;
    }
}
