package example.coap;

import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Set;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

import org.eclipse.californium.core.CoapClient;
import org.eclipse.californium.core.CoapHandler;
import org.eclipse.californium.core.CoapObserveRelation;
import org.eclipse.californium.core.CoapResponse;
import org.eclipse.californium.core.WebLink;
import org.eclipse.californium.core.coap.Request;
import org.eclipse.californium.core.network.CoapEndpoint;

/** The contract's client commands against one server URI ({@code coaps+tcp://host:port}). */
public final class DeviceClient implements AutoCloseable {
    private final URI base;
    private final CoapEndpoint endpoint;
    private final long timeoutMillis;
    private final boolean confirmable;
    private final boolean oscore;

    public DeviceClient(URI base, Pki pki, long timeoutMillis) throws Exception {
        this(base, pki, timeoutMillis, true, null);
    }

    /**
     * With {@code confirmable} false, requests are non-confirmable (over UDP
     * and DTLS; TCP has no message types). With {@code oscore} contexts, every
     * request is OSCORE-protected (RFC 8613), and so is every response.
     */
    public DeviceClient(URI base, Pki pki, long timeoutMillis, boolean confirmable,
            org.eclipse.californium.oscore.OSCoreCtxDB oscore) throws Exception {
        this.base = base;
        Transport t = Transport.byScheme(base);
        if (t.unsupported != null) throw new UnsupportedOperationException(t.unsupported);
        this.endpoint = t.clientEndpoint(pki, oscore);
        this.endpoint.start();
        this.timeoutMillis = timeoutMillis;
        this.confirmable = confirmable;
        this.oscore = oscore != null;
    }

    /** A response: its code ({@code 2.05}), Content-Format and payload. */
    public record Reply(String code, int format, byte[] payload) {
        static Reply of(CoapResponse r) {
            if (r == null) return new Reply("timeout", -1, new byte[0]);
            return new Reply(r.getCode().toString(), r.getOptions().getContentFormat(), r.getPayload());
        }

        /** The payload as text: a 4.00's diagnostic message. */
        public String text() {
            return payload == null ? "" : new String(payload, StandardCharsets.UTF_8);
        }
    }

    private CoapClient client(String path) {
        CoapClient c = new CoapClient(base.resolve(path));
        c.setEndpoint(endpoint);
        c.setTimeout(timeoutMillis);
        return c;
    }

    /** One CoapClient per path, kept: a load test sends thousands of requests. */
    private final java.util.Map<String, CoapClient> clients = new java.util.concurrent.ConcurrentHashMap<>();

    private Reply send(String path, Request req) throws Exception {
        if (!confirmable) req.setConfirmable(false);
        if (oscore) req.getOptions().setOscore(new byte[0]);
        return Reply.of(clients.computeIfAbsent(path, this::client).advanced(req));
    }

    public Reply get(String path, int accept) throws Exception {
        Request req = Request.newGet();
        if (accept >= 0) req.getOptions().setAccept(accept);
        return send(path, req);
    }

    public Reply put(String path, byte[] payload, int format) throws Exception {
        Request req = Request.newPut();
        req.setPayload(payload);
        if (format >= 0) req.getOptions().setContentFormat(format);
        return send(path, req);
    }

    public Reply post(String path, byte[] payload, int format) throws Exception {
        Request req = Request.newPost();
        req.setPayload(payload);
        if (format >= 0) req.getOptions().setContentFormat(format);
        return send(path, req);
    }

    /** The links in {@code /.well-known/core}. */
    public List<String> discover() throws Exception {
        CoapClient c = client("/");
        try {
            Set<WebLink> links = c.discover();
            List<String> out = new ArrayList<>();
            if (links != null) for (WebLink l : links) out.add(l.getURI());
            return out;
        } finally {
            c.shutdown();
        }
    }

    /**
     * The first {@code count} notifications of {@code path}'s observation,
     * then cancels it. After each notification but the last, {@code next} runs
     * (the scenario POSTs there, so the next notification comes).
     */
    public List<Reply> observe(String path, int count, long waitMillis, Step next) throws Exception {
        LinkedBlockingQueue<Reply> got = new LinkedBlockingQueue<>();
        CoapClient c = client(path);
        CoapObserveRelation rel = c.observe(new CoapHandler() {
            @Override
            public void onLoad(CoapResponse r) {
                got.add(Reply.of(r));
            }

            @Override
            public void onError() {
                got.add(new Reply("error", -1, new byte[0]));
            }
        });
        List<Reply> out = new ArrayList<>();
        try {
            long until = System.currentTimeMillis() + waitMillis;
            while (out.size() < count) {
                long left = until - System.currentTimeMillis();
                Reply r = left > 0 ? got.poll(left, TimeUnit.MILLISECONDS) : null;
                if (r == null) break;
                out.add(r);
                if (out.size() < count && next != null) next.run();
            }
        } finally {
            rel.proactiveCancel();
            Thread.sleep(50);
            c.shutdown();
        }
        return out;
    }

    /**
     * Observes {@code path} until the relation is cancelled: each notification
     * goes to {@code onNotification}. For the load test, which counts them.
     */
    public org.eclipse.californium.core.CoapObserveRelation observeAll(String path,
            java.util.function.Consumer<Reply> onNotification) throws Exception {
        CoapClient c = client(path);
        Request req = Request.newGet();
        req.setObserve();
        if (!confirmable) req.setConfirmable(false);
        if (oscore) req.getOptions().setOscore(new byte[0]);
        return c.observe(req, new CoapHandler() {
            @Override
            public void onLoad(CoapResponse r) {
                onNotification.accept(Reply.of(r));
            }

            @Override
            public void onError() {
                onNotification.accept(new Reply("error", -1, new byte[0]));
            }
        });
    }

    /** What runs between notifications. */
    public interface Step {
        void run() throws Exception;
    }

    @Override
    public void close() {
        clients.values().forEach(CoapClient::shutdown);
        endpoint.destroy();
    }
}
