package example.coap;

import java.io.IOException;
import java.io.InputStream;
import java.io.UncheckedIOException;
import java.util.List;

import example.coap.model.DeviceConfig;
import example.coap.model.SenmlPack;
import example.coap.model.SenmlRecord;
import example.coap.model.SenmlRecordAlt2;

/**
 * Building SenML packs with the generated types, and the contract's fixtures.
 *
 * <p>cddlc turns {@code senml-record}'s optional value choice into one record
 * type per alternative: {@code SenmlRecordAlt1} has no value,
 * {@code SenmlRecordAlt2} a numeric {@code v} (label 2), {@code Alt3} a string
 * {@code vs} (3), {@code Alt4} a boolean {@code vb} (4), {@code Alt5} data
 * {@code vd} (8). Members keyed by a label are named after the label's rule
 * in the schema: {@code baseName} is {@code bn} (-2), {@code name} is
 * {@code n} (0), {@code value} is {@code v} (2).
 */
public final class Senml {
    private Senml() {}

    /** A temperature record: {@code {0: name, 2: celsius, 6: time}}. */
    public static SenmlRecord temperature(String name, double celsius, long time) {
        return new SenmlRecord.Alt2(new SenmlRecordAlt2(
                null, null, null,   // bn, bt, bu
                name, null,         // n, u
                time,               // t
                celsius));          // v
    }

    /** What the server holds before anything is posted. */
    public static SenmlPack initial() {
        return new SenmlPack(List.of(new SenmlRecord.Alt2(new SenmlRecordAlt2(
                "urn:dev:ow:10e2073a01080063:", null, "Cel", "temp", null, 0L, 21.0))));
    }

    /** The simulated sensor's {@code n}th reading. */
    public static SenmlPack reading(long n) {
        return new SenmlPack(List.of(temperature("temp", 21.0 + (n % 8) * 0.25, n)));
    }

    public static DeviceConfig defaultConfig() {
        return DeviceConfig.decode(fixture("config-default"));
    }

    /** A fixture's bytes, from {@code ../schema/fixtures}, which the build copies into the jar. */
    public static byte[] fixture(String name) {
        try (InputStream in = Senml.class.getResourceAsStream("/fixtures/" + name + ".cbor")) {
            if (in == null) throw new IllegalStateException("no fixture " + name);
            return in.readAllBytes();
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }
}
