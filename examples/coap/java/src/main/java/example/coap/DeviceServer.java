package example.coap;

import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

import org.eclipse.californium.core.CoapResource;
import org.eclipse.californium.core.CoapServer;
import org.eclipse.californium.core.coap.CoAP.ResponseCode;
import org.eclipse.californium.core.coap.MediaTypeRegistry;
import org.eclipse.californium.core.coap.OptionSet;
import org.eclipse.californium.core.network.CoapEndpoint;
import org.eclipse.californium.core.server.resources.CoapExchange;

import example.coap.model.DeviceConfig;
import example.coap.model.DeviceStats;
import example.coap.model.SenmlPack;

/**
 * The contract's server: {@code /3303/0} (SenML readings, GET / Observe /
 * POST) and {@code /config} (GET / PUT), over each transport asked for.
 * Californium serves {@code /.well-known/core} from the resources' attributes.
 */
public final class DeviceServer implements AutoCloseable {
    /** {@code application/senml+cbor} (RFC 8428). */
    public static final int SENML_CBOR = 112;
    /** {@code application/cbor} (RFC 8949). */
    public static final int CBOR = 60;

    private final CoapServer server = new CoapServer(Configs.standard());
    private final ScheduledExecutorService sensor = Executors.newSingleThreadScheduledExecutor(r -> {
        Thread t = new Thread(r, "sensor");
        t.setDaemon(true);
        return t;
    });
    private final List<String> uris = new ArrayList<>();

    public DeviceServer(String host, int basePort, List<Transport> transports, Pki pki, long tickMillis)
            throws Exception {
        this(host, basePort, transports, pki, tickMillis, null, null);
    }

    /**
     * With {@code oscore}, the UDP endpoint accepts OSCORE-protected requests
     * from those contexts (and plain ones too); with {@code multicast}, it
     * also takes requests sent to that group.
     */
    public DeviceServer(String host, int basePort, List<Transport> transports, Pki pki, long tickMillis,
            Oscore oscore, Multicast multicast) throws Exception {
        Readings readings = new Readings();
        CoapResource object = new CoapResource("3303");
        object.setVisible(false);
        object.add(readings);
        server.add(object);
        server.add(new Config());
        server.add(new Stats());
        for (Transport t : transports) {
            int port = basePort == 0 ? 0 : basePort + t.portOffset;
            boolean udp = t == Transport.UDP;
            CoapEndpoint ep = t.serverEndpoint(new InetSocketAddress(host, port), pki,
                    udp && oscore != null ? oscore.serverDb() : null, udp ? multicast : null);
            server.addEndpoint(ep);
        }
        server.start();
        for (var ep : server.getEndpoints()) {
            InetSocketAddress a = ep.getAddress();
            String h = a.getAddress().getHostAddress();
            if (h.contains(":")) h = "[" + h + "]";
            uris.add(ep.getUri().getScheme() + "://" + h + ":" + a.getPort());
        }
        // The simulated sensor, when asked for (--tick-ms): a new reading
        // every tick while someone observes. Off by default, so nothing but a
        // client changes the readings.
        if (tickMillis > 0) {
            sensor.scheduleAtFixedRate(readings::tick, tickMillis, tickMillis, TimeUnit.MILLISECONDS);
        }
    }

    /** Where it listens, one URI per transport: {@code coaps+tcp://127.0.0.1:41234}. */
    public List<String> uris() {
        return uris;
    }

    @Override
    public void close() {
        sensor.shutdownNow();
        server.destroy();
    }

    // ── Shared request handling ──────────────────────────────────────────────

    /** 4.06 when the client accepts only a format this resource doesn't serve. */
    static boolean acceptable(CoapExchange ex, int format) {
        OptionSet o = ex.getRequestOptions();
        if (o.hasAccept() && o.getAccept() != format) {
            ex.respond(ResponseCode.NOT_ACCEPTABLE);
            return false;
        }
        return true;
    }

    /** 4.15 when the payload isn't in this resource's format. */
    static boolean supported(CoapExchange ex, int format) {
        OptionSet o = ex.getRequestOptions();
        if (!o.hasContentFormat() || o.getContentFormat() != format) {
            ex.respond(ResponseCode.UNSUPPORTED_CONTENT_FORMAT);
            return false;
        }
        return true;
    }

    /**
     * 4.00 with the decoder's message as a diagnostic payload: the generated
     * codec throws {@link IllegalArgumentException} (its {@code DecodeError}
     * says where and why) for bytes that don't decode or break a constraint.
     */
    static void badRequest(CoapExchange ex, IllegalArgumentException e) {
        ex.respond(ResponseCode.BAD_REQUEST, e.getMessage().getBytes(StandardCharsets.UTF_8),
                MediaTypeRegistry.TEXT_PLAIN);
    }

    // ── /3303/0: IPSO Temperature object 3303, instance 0 ────────────────────

    /** {@code /3303/0}: the instance is the observable resource; {@code /3303} only holds it. */
    static final class Readings extends CoapResource {
        private SenmlPack pack = Senml.initial();
        private long ticks;

        Readings() {
            super("0");
            setObservable(true);
            getAttributes().setTitle("Temperature");
            getAttributes().addContentType(SENML_CBOR);
            getAttributes().setObservable();
        }

        @Override
        public void handleGET(CoapExchange ex) {
            if (!acceptable(ex, SENML_CBOR)) return;
            ex.respond(ResponseCode.CONTENT, current().encode(), SENML_CBOR);
        }

        @Override
        public void handlePOST(CoapExchange ex) {
            if (!supported(ex, SENML_CBOR)) return;
            try {
                replace(SenmlPack.decode(ex.getRequestPayload()));
                POSTS.incrementAndGet();
            } catch (IllegalArgumentException e) {
                badRequest(ex, e);
                return;
            }
            ex.respond(ResponseCode.CHANGED);
            changed();
        }

        synchronized SenmlPack current() {
            return pack;
        }

        synchronized void replace(SenmlPack p) {
            pack = p;
        }

        /**
         * The simulated sensor: a new reading, only while observed, so a GET
         * after a POST sees what was posted. A real device reads its sensor
         * here, or wherever a new value arrives, and calls changed().
         */
        void tick() {
            if (getObserverCount() == 0) return;
            replace(Senml.reading(++ticks));
            changed();
        }
    }

    // ── /config ──────────────────────────────────────────────────────────────

    // ── /stats ───────────────────────────────────────────────────────────────

    /** Requests processed, for the load test's duplicate check: a duplicate isn't processed again. */
    static final java.util.concurrent.atomic.AtomicLong POSTS = new java.util.concurrent.atomic.AtomicLong();
    static final java.util.concurrent.atomic.AtomicLong PUTS = new java.util.concurrent.atomic.AtomicLong();

    /** {@code /stats}: a {@code device-stats} map. */
    static final class Stats extends CoapResource {
        Stats() {
            super("stats");
            getAttributes().setTitle("Requests processed");
            getAttributes().addContentType(CBOR);
        }

        @Override
        public void handleGET(CoapExchange ex) {
            if (!acceptable(ex, CBOR)) return;
            ex.respond(ResponseCode.CONTENT, new DeviceStats(POSTS.get(), PUTS.get()).encode(), CBOR);
        }
    }

    static final class Config extends CoapResource {
        private DeviceConfig config = Senml.defaultConfig();

        Config() {
            super("config");
            getAttributes().setTitle("Device configuration");
            getAttributes().addContentType(CBOR);
        }

        @Override
        public synchronized void handleGET(CoapExchange ex) {
            if (!acceptable(ex, CBOR)) return;
            ex.respond(ResponseCode.CONTENT, config.encode(), CBOR);
        }

        @Override
        public synchronized void handlePUT(CoapExchange ex) {
            if (!supported(ex, CBOR)) return;
            try {
                // decode() checks every constraint (interval .le 3600): a bad
                // value never reaches the device's state.
                config = DeviceConfig.decode(ex.getRequestPayload());
                PUTS.incrementAndGet();
            } catch (IllegalArgumentException e) {
                badRequest(ex, e);
                return;
            }
            ex.respond(ResponseCode.CHANGED);
        }
    }
}
