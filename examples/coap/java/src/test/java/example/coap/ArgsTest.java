package example.coap;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;

import java.net.URI;
import org.junit.jupiter.api.Test;

class ArgsTest {
    @Test
    void equalsJoinsAValue() {
        Main.Args a = new Main.Args(new String[] {
                "s3-gateway", "--s3=http://rgw.example:80", "--port=5683", "--name", "gw-0", "--expire-days=2"});
        assertEquals("s3-gateway", a.command);
        assertEquals(URI.create("http://rgw.example:80"), a.s3);
        assertEquals(5683, a.port);
        assertEquals("gw-0", a.name);
        assertEquals(2, a.expireDays);
        assertNull(a.unknown);
    }

    @Test
    void onlyTheFirstEqualsSplits() {
        assertArrayEquals(new String[] {"--notify", "http://h:8080/?a=b", "x=y"},
                Main.Args.splitEquals(new String[] {"--notify=http://h:8080/?a=b", "x=y"}));
    }

    @Test
    void anUnknownOptionIsRefused() throws Exception {
        Main.Args a = new Main.Args(new String[] {"server", "--hots", "0.0.0.0"});
        assertEquals("--hots", a.unknown);
        assertEquals(2, Main.run(new String[] {"server", "--hots", "0.0.0.0"}));
    }

    @Test
    void wordsAfterTheCommandStayArguments() {
        Main.Args a = new Main.Args(new String[] {"client", "--uri", "coap://h", "put-config", "fixture.cbor"});
        assertEquals("client", a.command);
        assertEquals(java.util.List.of("put-config", "fixture.cbor"), a.rest);
        assertNull(a.unknown);
    }
}
