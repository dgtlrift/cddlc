// Checks every type of `Schema.types` through the generated code, so these
// tests keep working when the app is pointed at another schema.

import XCTest
@testable import CddlcReferenceApp

final class RoundtripTests: XCTestCase {
    func testEverySampleRoundTripsByteForByte() throws {
        for type in Schema.types {
            guard let bytes = try type.sampleBytes() else { continue }
            let hex = Hex.encode(bytes)
            guard case let .decoded(d) = roundtrip(type, hex: hex) else {
                return XCTFail("\(type.name): \(roundtrip(type, hex: hex))")
            }
            XCTAssertTrue(d.identical, type.name)
            XCTAssertEqual(d.reencoded, Hex.grouped(bytes), type.name)
            XCTAssertFalse(d.diagnostic.isEmpty, type.name)
        }
    }

    func testTruncatedInputFails() throws {
        for type in Schema.types {
            guard let bytes = try type.sampleBytes(), bytes.count > 1 else { continue }
            guard case let .failed(f) = roundtrip(type, hex: Hex.encode(bytes.dropLast())) else {
                return XCTFail("\(type.name): decoded a truncated value")
            }
            XCTAssertFalse(f.message.isEmpty, type.name)
        }
    }

    func testWrongTypeSaysWhere() throws {
        // Every type's sample decoded as each other type: where one fails, the
        // generated decoder says where.
        for a in Schema.types {
            guard let bytes = try a.sampleBytes() else { continue }
            for b in Schema.types where b.name != a.name {
                if case let .failed(f) = roundtrip(b, hex: Hex.encode(bytes)) {
                    XCTAssertNotNil(f.path, "\(a.name) as \(b.name): \(f.message)")
                }
            }
        }
    }

    func testHex() {
        XCTAssertEqual(Hex.decode("00 ff\n0A"), [0x00, 0xff, 0x0a])
        XCTAssertNil(Hex.decode("abc"))
        XCTAssertNil(Hex.decode("zz"))
        XCTAssertEqual(Hex.encode([0x00, 0xff, 0x0a]), "00ff0a")
        XCTAssertEqual(Hex.grouped([1, 2, 3, 4, 5]), "01020304 05")
        XCTAssertEqual(Hex.decode(Hex.grouped([1, 2, 3, 4, 5])), [1, 2, 3, 4, 5])
        if case .badHex = roundtrip(Schema.types[0], hex: "xyz") {} else { XCTFail("accepted non-hex") }
    }
}
