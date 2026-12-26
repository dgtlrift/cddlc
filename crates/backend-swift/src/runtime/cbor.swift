// The CBOR codec (RFC 8949): definite lengths, maps in the order given, each
// float at its width, tags kept. Decoding is strict: well-formed input,
// valid UTF-8 text, and nothing after the item.

extension Cddl {
    /// Bytes are a byte string, and a float a float, in CBOR.
    static let isJSON = false

    public static func bytes(_ b: [UInt8]) -> CddlItem {
        CddlItem(.bytes(b))
    }

    public static func asBytes(_ item: CddlItem, _ at: String) throws -> [UInt8] {
        guard case let .bytes(b) = item.kind else {
            try mismatch(at, "a byte string", item)
        }
        return b
    }

    public static func tag(_ n: UInt64, _ item: CddlItem) -> CddlItem {
        CddlItem(.tag(n, item))
    }

    /// The tag's content: an error in it is reported at the tag.
    public static func untag(_ item: CddlItem, _ n: UInt64, _ at: String) throws -> CddlItem {
        guard case let .tag(m, content) = item.kind, m == n else {
            try bad(at, "expected CBOR tag \(n)", item, "tag \(n)")
        }
        var c = content
        c.offset = item.offset
        return c
    }

    static func head(_ major: UInt8, _ n: UInt64, _ out: inout [UInt8]) {
        let m = major << 5
        if n < 24 {
            out.append(m | UInt8(n))
        } else if n < 0x100 {
            out.append(m | 24)
            out.append(UInt8(n))
        } else if n < 0x10000 {
            out.append(m | 25)
            be(n, 2, &out)
        } else if n < 0x1_0000_0000 {
            out.append(m | 26)
            be(n, 4, &out)
        } else {
            out.append(m | 27)
            be(n, 8, &out)
        }
    }

    static func be(_ n: UInt64, _ width: Int, _ out: inout [UInt8]) {
        for i in stride(from: width - 1, through: 0, by: -1) {
            out.append(UInt8(truncatingIfNeeded: n >> (UInt64(i) * 8)))
        }
    }

    static func enc(_ item: CddlItem, _ out: inout [UInt8]) {
        switch item.kind {
        case let .uint(n): head(0, n, &out)
        case let .nint(n): head(1, n, &out)
        case let .float(x, w):
            if w == 16 {
                out.append(0xf9)
                be(UInt64(item.halfBits ?? halfBits(x) ?? 0x7c00), 2, &out)
            } else if w == 32 {
                out.append(0xfa)
                be(UInt64(Float(x).bitPattern), 4, &out)
            } else {
                out.append(0xfb)
                be(x.bitPattern, 8, &out)
            }
        case let .bool(b): out.append(b ? 0xf5 : 0xf4)
        case .null: out.append(0xf6)
        case .undefined: out.append(0xf7)
        case let .text(s):
            head(3, UInt64(s.utf8.count), &out)
            out.append(contentsOf: s.utf8)
        case let .bytes(b):
            head(2, UInt64(b.count), &out)
            out.append(contentsOf: b)
        case let .array(a):
            head(4, UInt64(a.count), &out)
            for x in a { enc(x, &out) }
        case let .map(m):
            head(5, UInt64(m.count), &out)
            for p in m {
                enc(p.key, &out)
                enc(p.value, &out)
            }
        case let .tag(n, x):
            head(6, n, &out)
            enc(x, &out)
        }
    }

    /// An item as CBOR bytes.
    public static func encode(_ item: CddlItem) throws -> [UInt8] {
        var out: [UInt8] = []
        enc(item, &out)
        return out
    }

    /// The CBOR encoding of a map key, for deterministic (dCBOR) order.
    public static func keyBytes(_ key: CddlItem) throws -> [UInt8] {
        try encode(key)
    }

    static func need(_ s: [UInt8], _ pos: Int, _ n: Int) throws {
        if n < 0 || n > s.count - pos {
            try malformed("cbor: unexpected end of input", pos)
        }
    }

    static func readArg(_ s: [UInt8], _ pos: inout Int, _ ai: UInt8) throws -> UInt64 {
        if ai < 24 { return UInt64(ai) }
        let width: Int
        switch ai {
        case 24: width = 1
        case 25: width = 2
        case 26: width = 4
        case 27: width = 8
        default: try malformed("cbor: invalid additional information \(ai)", pos)
        }
        try need(s, pos, width)
        var n: UInt64 = 0
        for _ in 0..<width {
            n = n << 8 | UInt64(s[pos])
            pos += 1
        }
        return n
    }

    /// A byte or text string, definite or in chunks.
    static func readString(_ s: [UInt8], _ pos: inout Int, _ major: UInt8, _ ai: UInt8) throws -> [UInt8] {
        if ai == 31 {
            var out: [UInt8] = []
            while true {
                try need(s, pos, 1)
                let ib = s[pos]
                pos += 1
                if ib == 0xff { return out }
                if ib >> 5 != major || ib & 31 == 31 {
                    try malformed("cbor: invalid chunk in an indefinite-length string", pos)
                }
                out.append(contentsOf: try readString(s, &pos, major, ib & 31))
            }
        }
        let n = try readArg(s, &pos, ai)
        guard n <= UInt64(s.count - pos) else {
            try malformed("cbor: unexpected end of input", pos)
        }
        let str = Array(s[pos..<(pos + Int(n))])
        pos += Int(n)
        return str
    }

    /// An item, with the offset it was read at.
    static func dec(_ s: [UInt8], _ pos: inout Int, _ depth: Int) throws -> CddlItem {
        let start = pos
        var item = try read(s, &pos, depth)
        item.offset = start
        return item
    }

    static func read(_ s: [UInt8], _ pos: inout Int, _ depth: Int) throws -> CddlItem {
        if depth > 64 {
            try malformed("cbor: nesting too deep", pos)
        }
        try need(s, pos, 1)
        let ib = s[pos]
        pos += 1
        let major = ib >> 5
        let ai = ib & 31
        switch major {
        case 0:
            return CddlItem(.uint(try readArg(s, &pos, ai)))
        case 1:
            return CddlItem(.nint(try readArg(s, &pos, ai)))
        case 2:
            return CddlItem(.bytes(try readString(s, &pos, major, ai)))
        case 3:
            let b = try readString(s, &pos, major, ai)
            guard utf8Valid(b[...]) else {
                try malformed("cbor: text is not valid UTF-8", pos)
            }
            return CddlItem(.text(String(decoding: b, as: UTF8.self)))
        case 4, 5:
            var n: UInt64? = nil
            if ai != 31 {
                n = try readArg(s, &pos, ai)
                // Each item takes at least a byte.
                if n! > UInt64(s.count - pos) {
                    try malformed("cbor: unexpected end of input", pos)
                }
            }
            var items: [CddlItem] = []
            var pairs: [CddlEntry] = []
            var i: UInt64 = 0
            while n == nil || i < n! {
                if n == nil {
                    try need(s, pos, 1)
                    if s[pos] == 0xff {
                        pos += 1
                        break
                    }
                }
                if major == 4 {
                    items.append(try dec(s, &pos, depth + 1))
                } else {
                    let k = try dec(s, &pos, depth + 1)
                    pairs.append(CddlEntry(k, try dec(s, &pos, depth + 1)))
                }
                i += 1
            }
            return major == 4 ? CddlItem(.array(items)) : CddlItem(.map(pairs))
        case 6:
            let n = try readArg(s, &pos, ai)
            return CddlItem(.tag(n, try dec(s, &pos, depth + 1)))
        default:
            break
        }
        switch ai {
        case 20: return CddlItem(.bool(false))
        case 21: return CddlItem(.bool(true))
        case 22: return CddlItem(.null)
        case 23: return CddlItem(.undefined)
        case 25:
            let h = UInt16(try readArg(s, &pos, 25))
            var item = CddlItem(.float(half(h), width: 16))
            item.halfBits = h
            return item
        case 26:
            let f = Float(bitPattern: UInt32(try readArg(s, &pos, 26)))
            return CddlItem(.float(Double(f), width: 32))
        case 27:
            return CddlItem(.float(Double(bitPattern: try readArg(s, &pos, 27)), width: 64))
        default:
            try malformed("cbor: unsupported simple value \(ai)", pos)
        }
    }

    /// CBOR bytes as an item.
    public static func decode(_ s: [UInt8]) throws -> CddlItem {
        var pos = 0
        let item = try dec(s, &pos, 0)
        if pos < s.count {
            try malformed("cbor: trailing data after the value", pos)
        }
        return item
    }
}
