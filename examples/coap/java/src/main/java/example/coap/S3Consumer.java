package example.coap;

import java.util.concurrent.atomic.AtomicLong;

import example.coap.model.PipelineRequest;
import example.coap.model.ReadingAck;
import example.coap.model.SenmlRecord;
import example.coap.s3.Events;
import example.coap.s3.Store;

/**
 * The S3 pipeline's consumer (s3/README.md): told by the store of each new
 * {@code pipeline-request} in the requests bucket, it fetches and decodes it
 * with the generated codec, works out a {@code reading-ack}, and stores that
 * at the same key in the responses bucket, which notifies the gateway.
 *
 * <p>It keeps no state, so it scales by running more of it: the store spreads
 * notifications over the consumers behind its endpoint. A repeated
 * notification finds the request already gone (or answers it again, with the
 * same ack, when {@code keep} is set).
 */
public final class S3Consumer implements AutoCloseable {
    private final String name;
    private final Store store;
    private final String requests;
    private final String responses;
    private final double alertAbove;
    private final boolean keep;
    private final Events events;
    final AtomicLong answered = new AtomicLong();
    final AtomicLong rejected = new AtomicLong();

    public S3Consumer(String name, Store store, String requests, String responses, String host, int eventsPort,
            int threads, double alertAbove, boolean keep) throws Exception {
        this.name = name;
        this.store = store;
        this.requests = requests;
        this.responses = responses;
        this.alertAbove = alertAbove;
        this.keep = keep;
        this.events = new Events(host, eventsPort, threads, this::onRequest);
    }

    public int eventsPort() {
        return events.port();
    }

    private void onRequest(Events.Created c) {
        if (!c.bucket().equals(requests)) return;
        byte[] cbor = store.get(requests, c.key());
        if (cbor == null) return; // answered already
        PipelineRequest req;
        try {
            req = PipelineRequest.decode(cbor);
            req.validate();
        } catch (IllegalArgumentException e) {
            // Nothing to answer: the gateway times the request out (5.04).
            rejected.incrementAndGet();
            System.err.println("consumer: " + c.key() + " is not a pipeline-request: " + e.getMessage());
            return;
        }
        ReadingAck ack = answer(req, name, alertAbove, System.currentTimeMillis());
        store.put(responses, req.gateway() + "/" + req.id() + ".cbor", ack.encode());
        if (!keep) store.delete(requests, c.key());
        answered.incrementAndGet();
    }

    /**
     * The application's answer: how many records carry a number, their
     * minimum, maximum and mean, and whether any is over {@code alertAbove}.
     */
    static ReadingAck answer(PipelineRequest req, String consumer, double alertAbove, long now) {
        long n = 0;
        double min = Double.POSITIVE_INFINITY;
        double max = Double.NEGATIVE_INFINITY;
        double sum = 0;
        for (SenmlRecord r : req.readings().items()) {
            if (!(r instanceof SenmlRecord.Alt2 a) || !(a.value().value() instanceof Number v)) continue;
            double d = v.doubleValue();
            n++;
            sum += d;
            min = Math.min(min, d);
            max = Math.max(max, d);
        }
        if (n == 0) return new ReadingAck(req.id(), consumer, now, 0, null, null, null, null);
        return new ReadingAck(req.id(), consumer, now, n, min, max, sum / n, max > alertAbove);
    }

    @Override
    public void close() {
        events.close();
    }
}
