package example.coap.s3;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.net.URI;

import org.junit.jupiter.api.Test;

/** The relay's routes: BUCKET[/PREFIX]=URL, as Ceph's per-bucket, per-prefix notifications. */
class RelayRouteTest {
    @Test
    void bucketOnly() {
        var r = Relay.Route.parse("coap-requests=http://consumer:8080/");
        assertEquals("coap-requests", r.bucket());
        assertEquals("", r.prefix());
        assertEquals(URI.create("http://consumer:8080/"), r.target());
        assertTrue(r.matches("coap-requests", "gateway-0/x.cbor"));
        assertFalse(r.matches("coap-responses", "gateway-0/x.cbor"));
    }

    @Test
    void bucketAndPrefix() {
        var r = Relay.Route.parse("coap-responses/gateway-1/=http://gateway-1:8080/");
        assertEquals("gateway-1/", r.prefix());
        assertTrue(r.matches("coap-responses", "gateway-1/x.cbor"));
        assertFalse(r.matches("coap-responses", "gateway-10/x.cbor"));
        assertFalse(r.matches("coap-responses", "gateway-0/x.cbor"));
    }

    @Test
    void needsATarget() {
        assertThrows(IllegalArgumentException.class, () -> Relay.Route.parse("coap-requests"));
    }
}
