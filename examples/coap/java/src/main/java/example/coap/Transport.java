package example.coap;

import java.net.InetSocketAddress;
import java.net.URI;
import java.util.Locale;

import javax.net.ssl.SSLContext;

import org.eclipse.californium.core.network.CoapEndpoint;
import org.eclipse.californium.elements.Connector;
import org.eclipse.californium.elements.UDPConnector;
import org.eclipse.californium.elements.UdpMulticastConnector;
import org.eclipse.californium.oscore.OSCoreCoapStackFactory;
import org.eclipse.californium.oscore.OSCoreCtxDB;
import org.eclipse.californium.elements.config.CertificateAuthenticationMode;
import org.eclipse.californium.elements.config.Configuration;
import org.eclipse.californium.elements.config.TcpConfig;
import org.eclipse.californium.scandium.DTLSConnector;
import org.eclipse.californium.scandium.config.DtlsConfig;
import org.eclipse.californium.scandium.config.DtlsConfig.DtlsRole;
import org.eclipse.californium.scandium.config.DtlsConnectorConfig;
import org.eclipse.californium.scandium.dtls.CertificateType;
import org.eclipse.californium.scandium.dtls.x509.SingleCertificateProvider;
import org.eclipse.californium.scandium.dtls.x509.StaticNewAdvancedCertificateVerifier;

/**
 * The contract's transports, each with its URI scheme, and how Californium
 * makes a server or client endpoint for it.
 *
 * <p>The secure transports authenticate both ends with X.509 certificates from
 * one CA (mutual TLS / DTLS): the server asks for the client's certificate and
 * the client checks the server's against the host in the URI.
 *
 * <p>Over TCP and TLS, both ends send a CSM first ({@link Csm}).
 */
public enum Transport {
    UDP("udp", "coap", false, 0, null),
    TCP("tcp", "coap+tcp", false, 0, null),
    SCTP("sctp", "coap+sctp", false, 0, "Californium has no SCTP connector"),
    DTLS("dtls", "coaps", true, 1, null),
    TLS("tls", "coaps+tcp", true, 1, null),
    /** Mutual DTLS over unicast SCTP (RFC 6083). */
    DTLS_SCTP("dtls-sctp", "coaps+sctp", true, 1,
            "Californium has no SCTP connector, so no DTLS over SCTP (RFC 6083)"),
    /** Mutual DTLS for each member, then one group key for the group's traffic, over SCTP multicast. */
    DTLS_GROUP_SCTP("dtls-group-sctp", "coaps+sctp-group", true, 1,
            "Californium has no SCTP connector, no SCTP multicast and no DTLS group keys");

    /** The name on the command line and in reports. */
    public final String id;
    /** The URI scheme (RFC 7252, RFC 8323; the SCTP ones are this contract's). */
    public final String scheme;
    /** Needs certificates. */
    public final boolean secure;
    /** Added to the base port: 5683 for coap, 5684 for coaps. */
    public final int portOffset;
    /** Why this build can't do it, or null when it can. */
    public final String unsupported;

    Transport(String id, String scheme, boolean secure, int portOffset, String unsupported) {
        this.id = id;
        this.scheme = scheme;
        this.secure = secure;
        this.portOffset = portOffset;
        this.unsupported = unsupported;
    }

    public static Transport byId(String id) {
        for (Transport t : values()) {
            if (t.id.equals(id.toLowerCase(Locale.ROOT))) return t;
        }
        throw new IllegalArgumentException("unknown transport '" + id + "' (udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp)");
    }

    public static Transport byScheme(URI uri) {
        for (Transport t : values()) {
            if (t.scheme.equals(uri.getScheme())) return t;
        }
        throw new IllegalArgumentException("unknown URI scheme in " + uri
                + " (coap, coap+tcp, coap+sctp, coaps, coaps+tcp, coaps+sctp, coaps+sctp-group)");
    }

    /** A server endpoint listening on {@code address}. */
    public CoapEndpoint serverEndpoint(InetSocketAddress address, Pki pki) throws Exception {
        return serverEndpoint(address, pki, null, null);
    }

    /**
     * A server endpoint listening on {@code address}; over UDP, with OSCORE
     * contexts ({@code oscore}, else none) and a multicast group to receive
     * from ({@code multicast}, else none).
     */
    public CoapEndpoint serverEndpoint(InetSocketAddress address, Pki pki, OSCoreCtxDB oscore, Multicast multicast)
            throws Exception {
        Configuration config = Configs.standard();
        Connector connector = switch (this) {
            case UDP -> {
                UDPConnector udp = new UDPConnector(address, config);
                if (multicast != null) {
                    // Requests to the group arrive here; responses go out
                    // from the unicast connector (RFC 7252 §8.2).
                    UdpMulticastConnector.Builder b = new UdpMulticastConnector.Builder()
                            .setLocalAddress(multicast.group())
                            .setMulticastReceiver(true)
                            .setConfiguration(config);
                    if (multicast.iface() != null) b.addMulticastGroup(multicast.group().getAddress(), multicast.iface());
                    else b.addMulticastGroup(multicast.group().getAddress());
                    udp.addMulticastReceiver(b.build());
                }
                yield udp;
            }
            case TCP -> new Csm.TcpServer(address, config);
            case DTLS -> {
                config.set(DtlsConfig.DTLS_ROLE, DtlsRole.SERVER_ONLY);
                config.set(DtlsConfig.DTLS_CLIENT_AUTHENTICATION_MODE, CertificateAuthenticationMode.NEEDED);
                yield dtls(config, address, Pki.require(pki, this));
            }
            case TLS -> {
                config.set(TcpConfig.TLS_CLIENT_AUTHENTICATION_MODE, CertificateAuthenticationMode.NEEDED);
                yield new Csm.TlsServer(Pki.require(pki, this).sslContext(), address, config);
            }
            default -> throw new UnsupportedOperationException(unsupported);
        };
        return builder(connector, config, oscore).build();
    }

    /** An endpoint builder, with the OSCORE stack when there are contexts. */
    private CoapEndpoint.Builder builder(Connector connector, Configuration config, OSCoreCtxDB oscore) {
        CoapEndpoint.Builder b = CoapEndpoint.builder().setConnector(connector).setConfiguration(config);
        if (oscore != null) b.setCoapStackFactory(new OSCoreCoapStackFactory()).setCustomCoapStackArgument(oscore);
        return b;
    }

    /** A client endpoint, on an ephemeral port. */
    public CoapEndpoint clientEndpoint(Pki pki) throws Exception {
        return clientEndpoint(pki, null);
    }

    /** A client endpoint, on an ephemeral port, with OSCORE contexts when given. */
    public CoapEndpoint clientEndpoint(Pki pki, OSCoreCtxDB oscore) throws Exception {
        Configuration config = Configs.standard();
        InetSocketAddress any = new InetSocketAddress(0);
        Connector connector = switch (this) {
            case UDP -> new UDPConnector(any, config);
            case TCP -> new Csm.TcpClient(config);
            case DTLS -> {
                config.set(DtlsConfig.DTLS_ROLE, DtlsRole.CLIENT_ONLY);
                yield dtls(config, any, Pki.require(pki, this));
            }
            case TLS -> {
                SSLContext ssl = Pki.require(pki, this).sslContext();
                yield new Csm.TlsClient(ssl, config);
            }
            default -> throw new UnsupportedOperationException(unsupported);
        };
        return builder(connector, config, oscore).build();
    }

    private static DTLSConnector dtls(Configuration config, InetSocketAddress address, Pki pki) {
        config.set(DtlsConfig.DTLS_CERTIFICATE_TYPES, java.util.List.of(CertificateType.X_509));
        DtlsConnectorConfig dtls = DtlsConnectorConfig.builder(config)
                .setAddress(address)
                .setCertificateIdentityProvider(
                        new SingleCertificateProvider(pki.privateKey(), pki.chain(), CertificateType.X_509))
                .setAdvancedCertificateVerifier(
                        StaticNewAdvancedCertificateVerifier.builder().setTrustedCertificates(pki.trusted()).build())
                .build();
        return new DTLSConnector(dtls);
    }
}
