package example.coap;

import java.net.InetSocketAddress;
import java.security.SecureRandom;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;

import org.eclipse.californium.core.CoapResource;
import org.eclipse.californium.core.CoapServer;
import org.eclipse.californium.core.coap.CoAP.ResponseCode;
import org.eclipse.californium.core.coap.CoAP.Type;
import org.eclipse.californium.core.coap.Response;
import org.eclipse.californium.core.network.CoapEndpoint;
import org.eclipse.californium.core.server.resources.CoapExchange;

import example.coap.model.JobStatus;
import example.coap.model.JobStatusState;
import example.coap.model.PipelineRequest;
import example.coap.model.PipelineRequestReply;
import example.coap.model.ReadingAck;
import example.coap.model.SenmlPack;
import example.coap.s3.Events;
import example.coap.s3.Store;

/**
 * The S3 pipeline's CoAP gateway (s3/README.md).
 *
 * <p>A POST of SenML readings to {@code /3303/0} is decoded with the generated
 * codec, wrapped in a {@code pipeline-request} and stored as
 * {@code <requests>/<gateway>/<id>.cbor}. A consumer answers with a
 * {@code reading-ack} at {@code <responses>/<gateway>/<id>.cbor}; the store's
 * notification of that object brings it back here, and the gateway answers the
 * client one of two ways:
 * <ul>
 * <li><b>separate</b> (default): the request is acknowledged at once, and the
 * ack comes later as a separate response (RFC 7252 §5.2.2); 5.04 if no ack
 * comes within the timeout.
 * <li><b>observe</b> ({@code ?reply=observe}): 2.01 Created at once, with
 * Location-Path {@code results/<id>} and a pending {@code job-status}; the
 * client observes {@code /results/<id>}, which turns {@code done} (with the
 * ack) or {@code failed}.
 * </ul>
 * Object keys start with the gateway's name, so with several gateways each
 * one's notifications can be routed to it alone (a filter per key prefix).
 */
public final class S3Gateway implements AutoCloseable {
    /** A request waiting for its ack: a separate response's exchange, or a result to observe. */
    private record Pending(CoapExchange exchange, Result result, long started) {}

    private final String name;
    private final Store store;
    private final String requests;
    private final String responses;
    private final long timeoutMillis;
    private final boolean keep;
    private final CoapServer server = new CoapServer(Configs.standard());
    private final CoapResource results = new CoapResource("results");
    private final Map<String, Pending> pending = new ConcurrentHashMap<>();
    private final ExecutorService io = Executors.newFixedThreadPool(32, daemon("s3-put"));
    private final ScheduledExecutorService timers = Executors.newSingleThreadScheduledExecutor(daemon("timeouts"));
    private final Events events;
    private final SecureRandom random = new SecureRandom();
    final AtomicLong taken = new AtomicLong();
    final AtomicLong answered = new AtomicLong();
    final AtomicLong timedOut = new AtomicLong();

    /**
     * @param eventsPort where the store's notifications come (HTTP)
     * @param keep leave the objects in the buckets (default: the gateway removes
     *        each response once it has it)
     */
    public S3Gateway(String name, String host, int port, List<Transport> transports, Pki pki, Store store,
            String requests, String responses, int eventsPort, long timeoutMillis, boolean keep) throws Exception {
        this.name = name;
        this.store = store;
        this.requests = requests;
        this.responses = responses;
        this.timeoutMillis = timeoutMillis;
        this.keep = keep;
        CoapResource object = new CoapResource("3303");
        object.setVisible(false);
        object.add(new Intake());
        server.add(object);
        server.add(results);
        for (Transport t : transports) {
            int p = port == 0 ? 0 : port + t.portOffset;
            CoapEndpoint ep = t.serverEndpoint(new InetSocketAddress(host, p), pki, null, null);
            server.addEndpoint(ep);
        }
        server.start();
        events = new Events(host, eventsPort, 16, this::onResponse);
    }

    public List<String> uris() {
        return server.getEndpoints().stream().map(ep -> {
            InetSocketAddress a = ep.getAddress();
            String h = a.getAddress().getHostAddress();
            if (h.contains(":")) h = "[" + h + "]";
            return ep.getUri().getScheme() + "://" + h + ":" + a.getPort();
        }).toList();
    }

    /** The HTTP endpoint the store's notifications for this gateway go to. */
    public int eventsPort() {
        return events.port();
    }

    /** {@code /3303/0}: readings in, into the pipeline. */
    private final class Intake extends CoapResource {
        Intake() {
            super("0");
            getAttributes().setTitle("Readings, through the S3 pipeline");
            getAttributes().addContentType(DeviceServer.SENML_CBOR);
        }

        @Override
        public void handlePOST(CoapExchange ex) {
            int cf = ex.getRequestOptions().getContentFormat();
            if (cf != DeviceServer.SENML_CBOR) {
                ex.respond(ResponseCode.UNSUPPORTED_CONTENT_FORMAT);
                return;
            }
            SenmlPack pack;
            try {
                pack = SenmlPack.decode(ex.getRequestPayload());
                pack.validate();
            } catch (IllegalArgumentException e) {
                ex.respond(ResponseCode.BAD_REQUEST, "not a senml-pack: " + e.getMessage());
                return;
            }
            boolean observe = "observe".equals(ex.getQueryParameter("reply"));
            String id = newId();
            PipelineRequest req = new PipelineRequest(id, name, "/3303/0", System.currentTimeMillis(),
                    observe ? PipelineRequestReply.OBSERVE : PipelineRequestReply.SEPARATE, pack);
            Result result = null;
            if (observe) {
                result = new Result(id);
                results.add(result);
            } else {
                // The empty ACK now (CON only), so the client doesn't
                // retransmit while the pipeline works; the answer follows.
                ex.accept();
            }
            Pending p = new Pending(observe ? null : ex, result, System.nanoTime());
            pending.put(id, p);
            taken.incrementAndGet();
            final Result r = result;
            io.execute(() -> {
                try {
                    store.put(requests, key(id), req.encode());
                } catch (RuntimeException e) {
                    pending.remove(id);
                    fail(p, ResponseCode.BAD_GATEWAY, "store: " + e.getMessage());
                    return;
                }
                if (r != null) {
                    Response created = new Response(ResponseCode.CREATED);
                    created.getOptions().setLocationPath("results/" + id);
                    created.getOptions().setContentFormat(DeviceServer.CBOR);
                    created.setPayload(r.status().encode());
                    ex.respond(created);
                }
            });
            timers.schedule(() -> {
                Pending late = pending.remove(id);
                if (late != null) {
                    timedOut.incrementAndGet();
                    fail(late, ResponseCode.GATEWAY_TIMEOUT, "no answer in " + timeoutMillis + " ms");
                }
            }, timeoutMillis, TimeUnit.MILLISECONDS);
        }
    }

    /** {@code /results/<id>}: observable, pending until the ack comes. */
    private final class Result extends CoapResource {
        private volatile JobStatus status;

        Result(String id) {
            super(id);
            setObservable(true);
            setObserveType(Type.CON);
            setVisible(false);
            status = new JobStatus(id, JobStatusState.PENDING, null, null);
        }

        JobStatus status() {
            return status;
        }

        void set(JobStatus s) {
            status = s;
            changed();
            // Kept a while for a late GET, then gone.
            timers.schedule(() -> results.delete(this), 60, TimeUnit.SECONDS);
        }

        @Override
        public void handleGET(CoapExchange ex) {
            ex.respond(ResponseCode.CONTENT, status.encode(), DeviceServer.CBOR);
        }
    }

    /** A notification from the responses bucket. */
    private void onResponse(Events.Created c) {
        if (!c.bucket().equals(responses) || !c.key().startsWith(name + "/") || !c.key().endsWith(".cbor")) return;
        String id = c.key().substring(name.length() + 1, c.key().length() - ".cbor".length());
        Pending p = pending.remove(id);
        if (p == null) return; // timed out, or a repeated notification
        byte[] cbor = store.get(responses, c.key());
        if (cbor == null) {
            fail(p, ResponseCode.BAD_GATEWAY, "notified, but no object " + c.key());
            return;
        }
        ReadingAck ack;
        try {
            ack = ReadingAck.decode(cbor);
            ack.validate();
        } catch (IllegalArgumentException e) {
            fail(p, ResponseCode.BAD_GATEWAY, "not a reading-ack: " + e.getMessage());
            return;
        }
        if (!keep) store.delete(responses, c.key());
        answered.incrementAndGet();
        if (p.exchange() != null) {
            p.exchange().respond(ResponseCode.CHANGED, ack.encode(), DeviceServer.CBOR);
        } else {
            p.result().set(new JobStatus(id, JobStatusState.DONE, ack, null));
        }
    }

    private void fail(Pending p, ResponseCode code, String why) {
        if (p.exchange() != null) {
            p.exchange().respond(code, why);
        } else {
            p.result().set(new JobStatus(p.result().getName(), JobStatusState.FAILED, null, why));
        }
    }

    private String key(String id) {
        return name + "/" + id + ".cbor";
    }

    private String newId() {
        byte[] b = new byte[8];
        random.nextBytes(b);
        return HexFormat.of().formatHex(b);
    }

    private static java.util.concurrent.ThreadFactory daemon(String name) {
        return r -> {
            Thread t = new Thread(r, name);
            t.setDaemon(true);
            return t;
        };
    }

    @Override
    public void close() {
        events.close();
        server.destroy();
        io.shutdownNow();
        timers.shutdownNow();
    }
}
