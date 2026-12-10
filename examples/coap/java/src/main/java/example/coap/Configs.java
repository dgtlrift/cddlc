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
}
