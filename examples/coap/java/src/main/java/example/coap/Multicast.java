package example.coap;

import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.NetworkInterface;
import java.net.SocketException;

/**
 * A multicast group to join or send to: {@code --mcast GROUP:PORT} and
 * {@code --mcast-if IFACE}.
 *
 * <p>The load test uses an administratively scoped group (239.255.56.83), not
 * All-CoAP-Nodes (224.0.1.187), so devices on the network don't answer, and
 * sends at a modest fixed rate: multicast reaches every host on the link.
 */
public record Multicast(InetSocketAddress group, NetworkInterface iface) {
    public static final String DEFAULT_GROUP = "239.255.56.83";

    /** Null when {@code spec} is null. */
    public static Multicast parse(String spec, String iface) throws Exception {
        if (spec == null) return null;
        int colon = spec.lastIndexOf(':');
        if (colon < 0) throw new IllegalArgumentException("--mcast GROUP:PORT, got " + spec);
        InetAddress group = InetAddress.getByName(spec.substring(0, colon));
        if (!group.isMulticastAddress()) throw new IllegalArgumentException(group + " isn't a multicast address");
        NetworkInterface ni = iface == null ? null : NetworkInterface.getByName(iface);
        if (iface != null && ni == null) throw new SocketException("no interface " + iface);
        return new Multicast(new InetSocketAddress(group, Integer.parseInt(spec.substring(colon + 1))), ni);
    }
}
