package example.coap;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;

import org.junit.jupiter.api.Test;

import example.coap.model.PipelineRequest;
import example.coap.model.PipelineRequestReply;
import example.coap.model.ReadingAck;
import example.coap.model.SenmlPack;
import example.coap.model.SenmlRecord;
import example.coap.model.SenmlRecordAlt1;

/** The consumer's answer, and the pipeline's objects through the generated codec. */
class S3ConsumerTest {
    private static PipelineRequest request(SenmlPack pack) {
        return new PipelineRequest("0a1b2c3d4e5f6071", "gateway-0", "/3303/0", 1_700_000_000_000L,
                PipelineRequestReply.SEPARATE, pack);
    }

    @Test
    void statisticsOfTheNumericRecords() {
        SenmlPack pack = new SenmlPack(List.of(
                Senml.temperature("t", 20.0, 1), Senml.temperature("t", 22.0, 2), Senml.temperature("t", 27.0, 3)));
        ReadingAck ack = S3Consumer.answer(request(pack), "consumer-a", 25.0, 42L);
        assertEquals("0a1b2c3d4e5f6071", ack.id());
        assertEquals("consumer-a", ack.consumer());
        assertEquals(42L, ack.processed());
        assertEquals(3, ack.accepted());
        assertEquals(20.0, ack.min());
        assertEquals(27.0, ack.max());
        assertEquals(23.0, ack.mean(), 1e-9);
        assertTrue(ack.alert());
    }

    @Test
    void noAlertAtOrBelowTheThreshold() {
        SenmlPack pack = new SenmlPack(List.of(Senml.temperature("t", 25.0, 1)));
        assertFalse(S3Consumer.answer(request(pack), "c", 25.0, 0).alert());
    }

    @Test
    void recordsWithoutANumberAreNotCounted() {
        SenmlPack pack = new SenmlPack(List.of(
                new SenmlRecord.Alt1(new SenmlRecordAlt1(null, null, null, "n", null, null))));
        ReadingAck ack = S3Consumer.answer(request(pack), "c", 25.0, 0);
        assertEquals(0, ack.accepted());
        assertNull(ack.min());
        assertNull(ack.alert());
    }

    @Test
    void theFixtureRoundTripsThroughAPipelineRequest() {
        SenmlPack pack = SenmlPack.decode(Senml.fixture("readings"));
        PipelineRequest req = request(pack);
        PipelineRequest back = PipelineRequest.decode(req.encode());
        back.validate();
        assertEquals(req.id(), back.id());
        assertEquals(PipelineRequestReply.SEPARATE, back.reply());
        assertEquals(pack.items().size(), back.readings().items().size());

        ReadingAck ack = S3Consumer.answer(back, "c", 25.0, 7);
        assertEquals(ack, ReadingAck.decode(ack.encode()));
    }
}
