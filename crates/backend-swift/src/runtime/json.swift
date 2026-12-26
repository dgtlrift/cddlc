// The JSON codec (RFC 8259): byte strings are base64url text without
// padding, and JSON has no tags. Decoding is strict: valid UTF-8, one value,
// nothing after it.

extension Cddl {
    /// Bytes are base64url text, and a float may be written as an integer.
    static let isJSON = true

    static let b64 = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_".utf8)

    /// Bytes are base64url text in JSON.
    public static func bytes(_ b: [UInt8]) -> CddlItem {
        var out: [UInt8] = []
        var i = 0
        while i + 2 < b.count {
            let n = UInt32(b[i]) << 16 | UInt32(b[i + 1]) << 8 | UInt32(b[i + 2])
            out += [b64[Int(n >> 18)], b64[Int(n >> 12 & 63)], b64[Int(n >> 6 & 63)], b64[Int(n & 63)]]
            i += 3
        }
        if b.count - i == 1 {
            let n = UInt32(b[i]) << 16
            out += [b64[Int(n >> 18)], b64[Int(n >> 12 & 63)]]
        } else if b.count - i == 2 {
            let n = UInt32(b[i]) << 16 | UInt32(b[i + 1]) << 8
            out += [b64[Int(n >> 18)], b64[Int(n >> 12 & 63)], b64[Int(n >> 6 & 63)]]
        }
        return CddlItem(.text(String(decoding: out, as: UTF8.self)))
    }

    public static func asBytes(_ item: CddlItem, _ at: String) throws -> [UInt8] {
        guard case let .text(t) = item.kind else {
            try mismatch(at, "base64url text", item)
        }
        var vals: [UInt32] = []
        for c in t.utf8 {
            switch c {
            case 65...90: vals.append(UInt32(c - 65))
            case 97...122: vals.append(UInt32(c - 71))
            case 48...57: vals.append(UInt32(c + 4))
            case 45: vals.append(62)
            case 95: vals.append(63)
            default: try bad(at, "invalid base64url", item, "base64url text")
            }
        }
        if vals.count % 4 == 1 {
            try bad(at, "invalid base64url", item, "base64url text")
        }
        var out: [UInt8] = []
        var i = 0
        while i < vals.count {
            let chunk = vals[i..<min(i + 4, vals.count)]
            var n: UInt32 = 0
            for (j, v) in chunk.enumerated() { n |= v << UInt32(18 - 6 * j) }
            out.append(UInt8(n >> 16 & 255))
            if chunk.count > 2 { out.append(UInt8(n >> 8 & 255)) }
            if chunk.count > 3 { out.append(UInt8(n & 255)) }
            i += 4
        }
        return out
    }

    /// JSON has no tags: the item is written as is.
    public static func tag(_ n: UInt64, _ item: CddlItem) -> CddlItem {
        item
    }

    /// JSON has no tags: the item is read as is.
    public static func untag(_ item: CddlItem, _ n: UInt64, _ at: String) throws -> CddlItem {
        item
    }

    /// The shortest decimal that reads back as the same float. A float32 or
    /// float16 is written as its exact value, which any reader takes as that
    /// float, whatever width it reads it at.
    static func num(_ x: Double) throws -> String {
        guard x.isFinite else {
            throw CddlError("json: cannot encode \(x)")
        }
        return "\(x)"
    }

    static func enc(_ item: CddlItem, _ out: inout String) throws {
        switch item.kind {
        case let .uint(n): out += "\(n)"
        case let .nint(n): out += nintText(n)
        case let .float(x, _): out += try num(x)
        case let .bool(b): out += b ? "true" : "false"
        case .null, .undefined: out += "null"
        case let .text(s): out += jsonQuote(s)
        case let .array(a):
            out += "["
            for (i, x) in a.enumerated() {
                if i > 0 { out += "," }
                try enc(x, &out)
            }
            out += "]"
        case let .map(m):
            out += "{"
            for (i, p) in m.enumerated() {
                if i > 0 { out += "," }
                guard let k = memberKey(p.key) else {
                    throw CddlError("json: a map key must be text or an integer, got " + kindName(p.key))
                }
                out += jsonQuote(k) + ":"
                try enc(p.value, &out)
            }
            out += "}"
        case .bytes, .tag:
            throw CddlError("json: cannot encode " + kindName(item))
        }
    }

    /// An item as JSON text, in UTF-8.
    public static func encode(_ item: CddlItem) throws -> [UInt8] {
        var out = ""
        try enc(item, &out)
        return Array(out.utf8)
    }

    /// A map key's text, for deterministic order.
    public static func keyBytes(_ key: CddlItem) throws -> [UInt8] {
        try encode(key)
    }

    static func jerr(_ msg: String, _ pos: Int) throws -> Never {
        try malformed("json: " + msg + " at byte \(pos + 1)", pos)
    }

    static func ws(_ s: [UInt8], _ pos: Int) -> Int {
        var p = pos
        while p < s.count, s[p] == 32 || s[p] == 9 || s[p] == 13 || s[p] == 10 { p += 1 }
        return p
    }

    static func hex4(_ s: [UInt8], _ at: Int) -> UInt32? {
        guard at + 4 <= s.count else { return nil }
        var n: UInt32 = 0
        for c in s[at..<(at + 4)] {
            switch c {
            case 48...57: n = n * 16 + UInt32(c - 48)
            case 65...70: n = n * 16 + UInt32(c - 55)
            case 97...102: n = n * 16 + UInt32(c - 87)
            default: return nil
            }
        }
        return n
    }

    static func readString(_ s: [UInt8], _ pos: inout Int) throws -> String {
        var out: [UInt8] = []
        pos += 1
        while true {
            guard pos < s.count else { try jerr("unterminated string", pos) }
            let c = s[pos]
            if c == 34 {
                pos += 1
                return String(decoding: out, as: UTF8.self)
            }
            if c < 0x20 { try jerr("control character in string", pos) }
            if c != 92 {
                out.append(c)
                pos += 1
                continue
            }
            let e: UInt8 = pos + 1 < s.count ? s[pos + 1] : 0
            switch e {
            case 34, 92, 47: out.append(e); pos += 2
            case 98: out.append(8); pos += 2
            case 102: out.append(12); pos += 2
            case 110: out.append(10); pos += 2
            case 114: out.append(13); pos += 2
            case 116: out.append(9); pos += 2
            case 117:
                guard var cp = hex4(s, pos + 2) else { try jerr("invalid \\u escape", pos) }
                pos += 6
                if cp >= 0xd800, cp <= 0xdbff, pos + 1 < s.count, s[pos] == 92, s[pos + 1] == 117,
                   let lo = hex4(s, pos + 2), lo >= 0xdc00, lo <= 0xdfff {
                    cp = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00)
                    pos += 6
                }
                guard let u = Unicode.Scalar(cp) else { try jerr("unpaired surrogate", pos) }
                out.append(contentsOf: Array(String(Character(u)).utf8))
            default:
                try jerr("invalid escape", pos)
            }
        }
    }

    static func readNumber(_ s: [UInt8], _ pos: inout Int) throws -> CddlItem {
        let start = pos
        var p = pos
        let digit = { (i: Int) -> Bool in i < s.count && s[i] >= 48 && s[i] <= 57 }
        if p < s.count, s[p] == 45 { p += 1 }
        guard digit(p) else { try jerr("invalid value", start) }
        if s[p] == 48 {
            p += 1
        } else {
            while digit(p) { p += 1 }
        }
        let intEnd = p
        var isFloat = false
        if p < s.count, s[p] == 46, digit(p + 1) {
            isFloat = true
            p += 1
            while digit(p) { p += 1 }
        }
        if p < s.count, s[p] == 101 || s[p] == 69 {
            var q = p + 1
            if q < s.count, s[q] == 43 || s[q] == 45 { q += 1 }
            if digit(q) {
                isFloat = true
                p = q
                while digit(p) { p += 1 }
            }
        }
        pos = p
        let text = String(decoding: s[start..<p], as: UTF8.self)
        if isFloat {
            guard let x = Double(text) else { try jerr("invalid number", start) }
            return CddlItem(.float(x, width: 64))
        }
        let neg = s[start] == 45
        let digits = String(decoding: s[(neg ? start + 1 : start)..<intEnd], as: UTF8.self)
        guard let n = UInt64(digits) else { try jerr("integer out of range", start) }
        return neg && n > 0 ? CddlItem(.nint(n - 1)) : CddlItem(.uint(n))
    }

    /// A value, with the offset it starts at.
    static func dec(_ s: [UInt8], _ pos: inout Int, _ depth: Int) throws -> CddlItem {
        pos = ws(s, pos)
        let start = pos
        var item = try read(s, &pos, depth)
        item.offset = start
        return item
    }

    static func lit(_ s: [UInt8], _ pos: Int, _ word: String) -> Bool {
        let w = Array(word.utf8)
        return pos + w.count <= s.count && Array(s[pos..<(pos + w.count)]) == w
    }

    static func read(_ s: [UInt8], _ pos: inout Int, _ depth: Int) throws -> CddlItem {
        if depth > 64 { try jerr("nesting too deep", pos) }
        let c: UInt8 = pos < s.count ? s[pos] : 0
        if c == 123 {
            var pairs: [CddlEntry] = []
            pos = ws(s, pos + 1)
            if pos < s.count, s[pos] == 125 {
                pos += 1
                return CddlItem(.map(pairs))
            }
            while true {
                pos = ws(s, pos)
                let keyAt = pos
                guard pos < s.count, s[pos] == 34 else { try jerr("expected a member name", pos) }
                let key = try readString(s, &pos)
                pos = ws(s, pos)
                guard pos < s.count, s[pos] == 58 else { try jerr("expected ':'", pos) }
                pos += 1
                pairs.append(CddlEntry(CddlItem(.text(key), offset: keyAt), try dec(s, &pos, depth + 1)))
                pos = ws(s, pos)
                let d: UInt8 = pos < s.count ? s[pos] : 0
                if d == 125 {
                    pos += 1
                    return CddlItem(.map(pairs))
                }
                guard d == 44 else { try jerr("expected ',' or '}'", pos) }
                pos += 1
            }
        }
        if c == 91 {
            var items: [CddlItem] = []
            pos = ws(s, pos + 1)
            if pos < s.count, s[pos] == 93 {
                pos += 1
                return CddlItem(.array(items))
            }
            while true {
                items.append(try dec(s, &pos, depth + 1))
                pos = ws(s, pos)
                let d: UInt8 = pos < s.count ? s[pos] : 0
                if d == 93 {
                    pos += 1
                    return CddlItem(.array(items))
                }
                guard d == 44 else { try jerr("expected ',' or ']'", pos) }
                pos += 1
            }
        }
        if c == 34 {
            return CddlItem(.text(try readString(s, &pos)))
        }
        if lit(s, pos, "true") {
            pos += 4
            return CddlItem(.bool(true))
        }
        if lit(s, pos, "false") {
            pos += 5
            return CddlItem(.bool(false))
        }
        if lit(s, pos, "null") {
            pos += 4
            return CddlItem(.null)
        }
        return try readNumber(s, &pos)
    }

    /// JSON text, in UTF-8, as an item.
    public static func decode(_ s: [UInt8]) throws -> CddlItem {
        guard utf8Valid(s[...]) else {
            try malformed("json: input is not valid UTF-8", 0)
        }
        var pos = 0
        let item = try dec(s, &pos, 0)
        if ws(s, pos) < s.count {
            try jerr("trailing data after the value", pos)
        }
        return item
    }
}
