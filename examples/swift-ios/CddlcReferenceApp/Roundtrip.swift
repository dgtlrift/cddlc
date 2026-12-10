// Decoding, re-encoding and reporting, independent of the schema and the UI.

import CddlSchema

/// One CDDL type of the schema: its decoder, its encoder, and a sample value.
struct SchemaType: Identifiable, Sendable {
    let name: String
    let decode: @Sendable ([UInt8]) throws -> any Sendable
    let encode: @Sendable (any Sendable) throws -> [UInt8]
    let sample: (any Sendable)?

    var id: String { name }

    init<T: Sendable>(
        _ name: String,
        decode: @escaping @Sendable ([UInt8]) throws -> T,
        encode: @escaping @Sendable (T) throws -> [UInt8],
        sample: T?
    ) {
        self.name = name
        self.decode = { try decode($0) }
        self.encode = { value in
            guard let v = value as? T else { throw WrongType(name: name) }
            return try encode(v)
        }
        self.sample = sample
    }

    /// The sample, encoded.
    func sampleBytes() throws -> [UInt8]? {
        guard let sample else { return nil }
        return try encode(sample)
    }
}

struct WrongType: Error, CustomStringConvertible {
    let name: String
    var description: String { "not a value of \(name)" }
}

/// What decoding some input did.
enum Outcome: Equatable, Sendable {
    /// It decoded: the value, and the input re-encoded from it.
    case decoded(Decoded)
    /// It didn't: where and why.
    case failed(Failure)
    /// The input isn't hex.
    case badHex(String)
}

struct Decoded: Equatable, Sendable {
    /// The decoded Swift value.
    var value: String
    /// The input in CBOR diagnostic notation.
    var diagnostic: String
    /// The value encoded again, as hex in groups of four bytes.
    var reencoded: String
    /// Whether encoding gave back the input byte for byte.
    var identical: Bool
}

struct Failure: Equatable, Sendable {
    var message: String
    /// Where, from the root: `$.readings[1].value`.
    var path: String?
    var offset: Int?
    /// The item found there, in diagnostic notation.
    var found: String?
    var expected: String?
    /// The item had the right type but broke a control (`.size`, `.le`, ...).
    var constraint = false
    /// For a choice: why each alternative didn't decode.
    var attempts: [String] = []

    init(_ error: any Error) {
        if let e = error as? CddlError {
            message = e.message
            path = e.path
            offset = e.offset
            found = e.found
            expected = e.expected
            constraint = e.constraint
            attempts = e.attempts
        } else {
            message = String(describing: error)
        }
    }
}

/// Decode `hex` as a `type`, then encode the value again.
func roundtrip(_ type: SchemaType, hex: String) -> Outcome {
    guard let input = Hex.decode(hex) else {
        return .badHex("Not hex: use pairs of the digits 0-9 and a-f.")
    }
    let value: any Sendable
    do {
        value = try type.decode(input)
    } catch {
        return .failed(Failure(error))
    }
    let diagnostic = (try? Cddl.diag(Cddl.decode(input))) ?? ""
    do {
        let again = try type.encode(value)
        return .decoded(Decoded(
            value: String(reflecting: value),
            diagnostic: diagnostic,
            reencoded: Hex.grouped(again),
            identical: again == input
        ))
    } catch {
        return .failed(Failure(error))
    }
}

enum Hex {
    static func encode<S: Sequence>(_ bytes: S) -> String where S.Element == UInt8 {
        let digits = Array("0123456789abcdef".utf8)
        var out: [UInt8] = []
        for b in bytes {
            out.append(digits[Int(b >> 4)])
            out.append(digits[Int(b & 15)])
        }
        return String(decoding: out, as: UTF8.self)
    }

    /// Hex in groups of four bytes, so long input wraps between groups.
    static func grouped<S: Sequence>(_ bytes: S) -> String where S.Element == UInt8 {
        let all = Array(bytes)
        return stride(from: 0, to: all.count, by: 4)
            .map { encode(all[$0..<min($0 + 4, all.count)]) }
            .joined(separator: " ")
    }

    /// Hex digits to bytes; whitespace is ignored. Nil when it isn't hex.
    static func decode(_ text: String) -> [UInt8]? {
        var nibbles: [UInt8] = []
        for c in text.utf8 {
            switch c {
            case 48...57: nibbles.append(c - 48)
            case 97...102: nibbles.append(c - 87)
            case 65...70: nibbles.append(c - 55)
            case 32, 9, 10, 13: continue
            default: return nil
            }
        }
        guard nibbles.count % 2 == 0 else { return nil }
        return stride(from: 0, to: nibbles.count, by: 2).map { nibbles[$0] << 4 | nibbles[$0 + 1] }
    }
}
