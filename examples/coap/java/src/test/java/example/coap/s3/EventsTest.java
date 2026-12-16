package example.coap.s3;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.charset.StandardCharsets;
import java.util.List;

import org.junit.jupiter.api.Test;

/** S3 notification bodies, as Ceph RGW, versitygw and AWS send them. */
class EventsTest {
    private static List<Events.Created> parse(String json) throws Exception {
        return Events.parse(json.getBytes(StandardCharsets.UTF_8));
    }

    @Test
    void objectCreatedRecord() throws Exception {
        var got = parse("""
                {"Records":[{"eventVersion":"2.2","eventSource":"ceph:s3","eventName":"ObjectCreated:Put",
                  "s3":{"bucket":{"name":"coap-responses"},"object":{"key":"gateway-0/0a1b2c3d4e5f6071.cbor","size":120}}}]}
                """);
        assertEquals(List.of(new Events.Created("coap-responses", "gateway-0/0a1b2c3d4e5f6071.cbor")), got);
    }

    @Test
    void awsStyleEventNameWithPrefix() throws Exception {
        // AWS and versitygw write "ObjectCreated:Put"; some stores "s3:ObjectCreated:Put".
        var got = parse("""
                {"Records":[{"eventName":"s3:ObjectCreated:Put","s3":{"bucket":{"name":"b"},"object":{"key":"k"}}}]}
                """);
        assertEquals(1, got.size());
    }

    @Test
    void keysAreUrlDecoded() throws Exception {
        var got = parse("""
                {"Records":[{"eventName":"ObjectCreated:Put","s3":{"bucket":{"name":"b"},"object":{"key":"a+b/c%2Fd.cbor"}}}]}
                """);
        assertEquals("a b/c/d.cbor", got.get(0).key());
    }

    @Test
    void deletesAndTestEventsAreIgnored() throws Exception {
        assertTrue(parse("""
                {"Records":[{"eventName":"ObjectRemoved:Delete","s3":{"bucket":{"name":"b"},"object":{"key":"k"}}}]}
                """).isEmpty());
        assertTrue(parse("""
                {"Records":[{"eventName":"s3:TestEvent","s3":{"bucket":{"name":"b"},"object":{"key":""}}}]}
                """).isEmpty());
        assertTrue(Events.parse(new byte[0]).isEmpty());
    }

    @Test
    void severalRecordsInOneBody() throws Exception {
        var got = parse("""
                {"Records":[
                  {"eventName":"ObjectCreated:Put","s3":{"bucket":{"name":"b"},"object":{"key":"1"}}},
                  {"eventName":"ObjectCreated:Copy","s3":{"bucket":{"name":"b"},"object":{"key":"2"}}}]}
                """);
        assertEquals(List.of("1", "2"), got.stream().map(Events.Created::key).toList());
    }

    @Test
    void notJson() {
        assertThrows(Exception.class, () -> parse("not json"));
    }
}
