// The one file of the app that knows the schema. Everything else works with
// whatever `Schema.types` lists, so a new schema needs only this file changed:
// regenerate (./generate.sh my.cddl), then list its types here.
//
// cddlc generates, for every CDDL type, static `encode` / `decode` functions
// (on `<Name>Codec` for an alias of a primitive, such as `device-id = tstr`).

import CddlSchema

enum Schema {
    /// Shown as the app's title.
    static let title = "IoT sensor"

    /// The schema's types, each with a sample value for "Load sample".
    static let types: [SchemaType] = [
        SchemaType(
            "sensor-message",
            decode: { try SensorMessage.decode($0) },
            encode: { try SensorMessage.encode($0) },
            sample: SensorMessage(
                version: 1,
                deviceId: "sensor-0000-0001",
                timestamp: 1_765_000_000,
                readings: Readings([
                    SensorReading(sensorType: .temperature, value: 21.5, unit: "C"),
                    SensorReading(sensorType: .humidity, value: 40.25),
                ])
            )
        ),
        SchemaType(
            "sensor-reading",
            decode: { try SensorReading.decode($0) },
            encode: { try SensorReading.encode($0) },
            sample: SensorReading(sensorType: .pressure, value: 1013.25, unit: "hPa")
        ),
        SchemaType(
            "readings",
            decode: { try Readings.decode($0) },
            encode: { try Readings.encode($0) },
            sample: Readings([SensorReading(sensorType: .humidity, value: 55)])
        ),
        SchemaType(
            "sensor-type",
            decode: { try SensorType.decode($0) },
            encode: { try SensorType.encode($0) },
            sample: SensorType.temperature
        ),
        SchemaType(
            "device-id",
            decode: { try DeviceIdCodec.decode($0) },
            encode: { try DeviceIdCodec.encode($0) },
            sample: "sensor-0000-0001"
        ),
    ]
}
