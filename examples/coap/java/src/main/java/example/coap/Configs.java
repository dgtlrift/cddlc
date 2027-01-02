package example.coap;

import org.eclipse.californium.core.config.CoapConfig;
import org.eclipse.californium.elements.config.Configuration;
import org.eclipse.californium.elements.config.TcpConfig;
import org.eclipse.californium.elements.config.UdpConfig;
import org.eclipse.californium.scandium.config.DtlsConfig;

/** Californium's settings, without the Californium3.properties file it writes by default. */
final class Configs {
    static {
        CoapConfig.register();
        UdpConfig.register();
        TcpConfig.register();
        DtlsConfig.register();
        // Without this, Californium writes Californium3.properties to the
        // working directory the first time it needs its defaults.
        Configuration.setStandard(Configuration.createStandardWithoutFile());
    }

    private Configs() {}

    /** A fresh copy of the defaults, so one endpoint's settings don't leak into another's. */
    static Configuration standard() {
        return Configuration.createStandardWithoutFile();
    }

    /**
     * A server endpoint's settings: the defaults, with duplicate detection
     * (RFC 7252 §4.5) bounded per peer. Californium's default deduplicator
     * keeps every exchange, with its request and response, for
     * EXCHANGE_LIFETIME (247 s) whatever the rate: at tens of thousands of
     * requests a second that is gigabytes, the heap fills, and the server
     * slows to a crawl in garbage collection. This one keeps the last
     * {@link CoapConfig#DEFAULT_PEERS_MARK_AND_SWEEP_MESSAGES} (64) per peer
     * for the same time, still far more than a client has outstanding
     * (NSTART is 1).
     */
    static Configuration server() {
        Configuration config = standard();
        config.set(CoapConfig.DEDUPLICATOR, CoapConfig.DEDUPLICATOR_PEERS_MARK_AND_SWEEP);
        return config;
    }
}
