//! The runtime emitted into every generated Lua module: the item model, type
//! checks, and a self-contained CBOR or JSON codec. Lua 5.3+ (integer
//! subtype, bitwise operators, `string.pack`, `utf8`, `math.ult`).

/// The item model and checks, shared by both formats.
pub const COMMON: &str = r#"-- ── Runtime ───────────────────────────────────────────────────────────────────
--
-- Every value converts to an item { k = kind, v = value }, so text and bytes
-- (both Lua strings) and integers and floats stay apart: kinds are uint, nint,
-- float, bool, null, text, bytes, array, map and tag. A uint above 2^63 is held
-- as its 64-bit pattern (a negative Lua integer) and compared with math.ult.

local R = {}

--- A CDDL nil: CBOR or JSON null. Lua's nil can't be stored in a table.
local NULL = setmetatable({}, { __name = "cddl.null", __tostring = function() return "null" end })
M.null = NULL

-- The last decode failure, to say where and why (dgtlrift/cddlc#164): the item
-- that failed, what was expected there, and whether it broke a constraint.
local failure
-- The item each list or table was read from (an array's items, a map's members).
local whole = setmetatable({}, { __mode = "k" })
-- Each decoded item's byte offset, its tags included (dgtlrift/cddlc#164):
-- beside the item, not in it, as an `any` member is the item itself.
local offsets = setmetatable({}, { __mode = "k" })
R.whole = whole
-- The order a map's other entries were decoded in, when it has several members
-- with computed keys (dgtlrift/cddlc#136): { member, index } for each. Beside
-- the value, not in it, so comparing values leaves it out.
R.wire_order = setmetatable({}, { __mode = "k" })
-- The item read last, which a member's constraint checks refer to.
local last

--- Raises `at: msg`. With `item`, the failure is the item's: `explain` gives
--- its path.
local function fail(at, msg, item, expected, constraint)
  local text = at .. ": " .. msg
  failure = { msg = text, item = item, expected = expected or msg, constraint = constraint or false }
  error(text, 0)
end
R.fail = fail

--- A member's constraint broken by the item read last.
function R.violated(at, desc) fail(at, desc, last, desc, true) end

--- Fails unless `n` items or entries of `item` (an array or a map) are from
--- `min` to `max` (nil: any), as `+` and `n*m` say (dgtlrift/cddlc#505).
function R.count(item, n, min, max, at, of)
  if n < min then
    local want = "at least " .. min .. " " .. of
    fail(at, want .. ", got " .. n, item, want)
  end
  if max and n > max then
    local want = "at most " .. max .. " " .. of
    fail(at, want .. ", got " .. n, item, want)
  end
end

--- How many entries a table has.
function R.size(t)
  local n = 0
  for _ in pairs(t) do n = n + 1 end
  return n
end

--- Which items of a record each member takes, when the array's length doesn't
--- say (dgtlrift/cddlc#134): in order, greedily, with backtracking, as CDDL
--- matches a group. `bounds`: each member's { fewest, most } (most nil: no
--- most). `fit(m, i)`: whether item `i` (from 1) is a value of member `m`.
--- Returns each member's count, or nil and the furthest item (from 1) no
--- member takes (`n + 1` when there are too few).
function R.match(bounds, n, fit)
  local members = #bounds
  local need = { [members + 1] = 0 }
  for m = members, 1, -1 do need[m] = need[m + 1] + bounds[m][1] end
  if n < need[1] then return nil, n + 1 end
  local memo, counts, stuck = {}, {}, 0
  local function fits(m, i)
    local key = m * (n + 2) + i
    local r = memo[key]
    if r == nil then
      r = fit(m, i) and true or false
      memo[key] = r
    end
    return r
  end
  local function go(m, i)
    if m > members then
      if i == n then return true end
      if i > stuck then stuck = i end
      return false
    end
    local cap = n - i - need[m + 1]
    local most = bounds[m][2]
    if most and most < cap then cap = most end
    local run = 0
    while run < cap and fits(m, i + run + 1) do run = run + 1 end
    if run < bounds[m][1] then
      if i + run > stuck then stuck = i + run end
      return false
    end
    for k = run, bounds[m][1], -1 do
      counts[m] = k
      if go(m + 1, i + k) then return true end
    end
    return false
  end
  if go(1, 0) then return counts end
  return nil, stuck + 1
end

--- A key no member has: the failure is its value's.
function R.unknown(m, k, at) fail(at, "unknown member " .. k, m[k], "no other members (" .. at .. ")") end

function R.uint(n) return { k = "uint", v = n } end
function R.int(n) if n < 0 then return { k = "nint", v = n } end return { k = "uint", v = n } end
-- A number as a float: an integer converted, a float kept (`x + 0.0` would
-- make -0.0 into 0.0).
function R.tofloat(x)
  if math.type(x) == "integer" then return x + 0.0 end
  return x
end

function R.f32(x) return { k = "float", v = R.tofloat(x), w = 32 } end
-- A float16 (JSON: a number); CBOR's codec writes it at 16 bits.
function R.f16(x) return { k = "float", v = R.tofloat(x), w = 32 } end
function R.f64(x) return { k = "float", v = R.tofloat(x), w = 64 } end
function R.bool(b) return { k = "bool", v = b } end
function R.null() return { k = "null" } end
function R.text(s) return { k = "text", v = s } end
function R.bytes(s) return { k = "bytes", v = s } end
function R.array(items) return { k = "array", v = items } end
--- A map: a list of { key, item } pairs, in the order they are written.
function R.map(pairs) return { k = "map", v = pairs } end

local KINDS = {
  uint = "an unsigned integer", nint = "a negative integer", float = "a float", bool = "a bool",
  null = "null", text = "text", bytes = "a byte string", array = "an array", map = "a map", tag = "a tag",
}

function R.kind_name(item) return KINDS[item.k] or "an unknown value" end

local function mismatch(at, want, item) fail(at, "expected " .. want .. ", got " .. R.kind_name(item), item, want) end
R.mismatch = mismatch

--- `item`, if its kind is one of `kinds` (a set): a choice of primitives
--- (`int / float`) takes only their kinds (dgtlrift/cddlc#505).
function R.of_kind(item, kinds, want, at)
  last = item
  local k = item.k
  if kinds[k] then return item end
  if R.is_json and ((kinds.bytes and k == "text") or (kinds.float and (k == "uint" or k == "nint"))) then
    return item
  end
  mismatch(at, want, item)
end

-- ── Items to Lua values, each kind checked ─────────────────────────────────────

function R.as_uint(item, at)
  last = item
  if item.k ~= "uint" then mismatch(at, "an unsigned integer", item) end
  return item.v
end

function R.as_int(item, at)
  last = item
  if item.k == "nint" or (item.k == "uint" and item.v >= 0) then return item.v end
  if item.k == "uint" then fail(at, "integer out of range", item, "an integer") end
  mismatch(at, "an integer", item)
end

function R.as_float(item, at)
  last = item
  if item.k == "float" then return item.v end
  if item.k == "nint" then return item.v + 0.0 end
  if item.k == "uint" then
    if item.v < 0 then return (item.v >> 1) * 2.0 + (item.v & 1) end -- above 2^63
    return item.v + 0.0
  end
  mismatch(at, "a number", item)
end

function R.as_bool(item, at)
  last = item
  if item.k ~= "bool" then mismatch(at, "a bool", item) end
  return item.v
end

function R.as_text(item, at)
  last = item
  if item.k ~= "text" then mismatch(at, "text", item) end
  return item.v
end

function R.as_null(item, at)
  last = item
  if item.k ~= "null" then mismatch(at, "null", item) end
  return NULL
end

function R.as_array(item, at)
  if item.k ~= "array" then mismatch(at, "an array", item) end
  whole[item.v] = item
  return item.v
end

--- Whether a key item is one of a map's named members' keys, by type: text
--- in `texts`, or an integer in `ints` (dgtlrift/cddlc#181).
function R.is_named_key(key, texts, ints)
  local list = key.k == "text" and texts or (key.k == "uint" or key.k == "nint") and ints or nil
  if list == nil then return false end
  for _, x in ipairs(list) do
    if x == key.v then return true end
  end
  return false
end

--- A map's named members, keyed as as_map keys them: only the entries whose
--- keys are named members' keys by type, so a text "1" isn't the member 1.
function R.named_members(item, at, texts, ints)
  if item.k ~= "map" then mismatch(at, "a map", item) end
  local m = {}
  for _, p in ipairs(item.v) do
    local key = p[1]
    if R.is_named_key(key, texts, ints) then
      m[key.k == "text" and key.v or string.format("%d", key.v)] = p[2]
    end
  end
  whole[m] = item
  return m
end

--- An other entry's key, read by `f`: one of another type is a member the
--- map doesn't have, as in a struct (dgtlrift/cddlc#318).
function R.other_key(f, value, expected)
  local ok, key = pcall(f)
  if not ok then fail(expected, "found " .. R.kind_name(value), value, expected) end
  return key
end

--- A map item as a table from text key to item.
function R.as_map(item, at)
  if item.k ~= "map" then mismatch(at, "a map", item) end
  local m = {}
  for _, p in ipairs(item.v) do
    local key = p[1]
    -- Keys are read as text: an integer key as its decimal text (dgtlrift/cddlc#176).
    local kv
    if key.k == "text" then kv = key.v
    -- A uint above 2^63 is its unsigned decimal, not its 64-bit pattern's.
    elseif key.k == "uint" then kv = R.uint_text(key.v)
    elseif key.k == "nint" then kv = string.format("%d", key.v)
    else fail(at, "map keys must be text or integers", key, "text or an integer") end
    if m[kv] ~= nil then fail(at, "duplicate key \"" .. kv .. "\"", item, "no duplicate keys") end
    m[kv] = p[2]
  end
  whole[m] = item
  return m
end

function R.required(m, key, at)
  local item = m[key]
  if item == nil then fail(at, "missing member \"" .. key .. "\"", whole[m], "member '" .. key .. "' (" .. at .. ")") end
  return item
end

--- Whether an optional member is present (null counts as absent).
function R.present(m, key)
  local item = m[key]
  return item ~= nil and item.k ~= "null"
end

-- ── Checks on Lua values before encoding ───────────────────────────────────────

local function lua_kind(x) return math.type(x) or type(x) end

function R.want_integer(x, at)
  if math.type(x) ~= "integer" then fail(at, "expected an integer, got " .. lua_kind(x)) end
end

function R.want_number(x, at)
  if type(x) ~= "number" then fail(at, "expected a number, got " .. lua_kind(x)) end
end

function R.want_boolean(x, at)
  if type(x) ~= "boolean" then fail(at, "expected a boolean, got " .. lua_kind(x)) end
end

function R.want_string(x, at)
  if type(x) ~= "string" then fail(at, "expected a string, got " .. lua_kind(x)) end
end

--- An `any` member's value: an item, as `decode` reads one (dgtlrift/cddlc#178).
function R.want_item(x, at)
  if type(x) ~= "table" or KINDS[x.k] == nil then fail(at, "expected an item, got " .. lua_kind(x)) end
end

function R.want_text(x, at)
  R.want_string(x, at)
  if not utf8.len(x) then fail(at, "text is not valid UTF-8") end
end

function R.want_null(x, at)
  if x ~= NULL then fail(at, "expected null (M.null), got " .. lua_kind(x)) end
end

function R.want_table(x, at)
  if type(x) ~= "table" then fail(at, "expected a table, got " .. lua_kind(x)) end
end

--- a <= b, unsigned.
function R.ule(a, b) return a == b or math.ult(a, b) end

-- ── Any value (an inline type choice) ──────────────────────────────────────────

function R.from_lua(x)
  local t = math.type(x)
  if t == "integer" then return R.int(x) end
  if t == "float" then return R.f64(x) end
  if type(x) == "string" then return R.text(x) end
  if type(x) == "boolean" then return R.bool(x) end
  if x == NULL then return R.null() end
  -- A value of a named type encodes as its type does (RFC 8727's choice of maps).
  local mt = type(x) == "table" and getmetatable(x)
  if mt and mt.to_raw then return mt.to_raw(x) end
  fail("value", "cannot encode " .. lua_kind(x))
end

--- As from_lua, for a choice whose only integers are uints: a negative
--- integer is one above 2^63, as its 64-bit pattern (dgtlrift/cddlc#500).
function R.from_lua_u(x)
  if math.type(x) == "integer" then return R.uint(x) end
  return R.from_lua(x)
end

--- As from_lua, an integer as a uint when `uint`, a string as bytes when
--- `bytes`: a choice with `bstr` and no `tstr` (dgtlrift/cddlc#505).
function R.from_lua_as(x, uint, bytes)
  if uint and math.type(x) == "integer" then return R.uint(x) end
  if bytes and type(x) == "string" then return R.bytes(x) end
  return R.from_lua(x)
end

--- The first of `alts` (functions from an item to a value) that reads `item`:
--- a choice of named types. Raises the last one's error if none does.
function R.first_of(item, alts)
  local err
  for _, f in ipairs(alts) do
    local ok, v = pcall(f, item)
    if ok then return v end
    err = v
  end
  error(err, 0)
end

function R.to_lua(item)
  local k = item.k
  if k == "uint" or k == "nint" or k == "float" or k == "bool" or k == "text" or k == "bytes" then return item.v end
  if k == "null" then return NULL end
  return item
end

-- ── Decode errors (dgtlrift/cddlc#164) ─────────────────────────────────────────

-- The item a decode read, which a failure's path is found in.
local root
function R.set_root(item) root = item; failure = nil end

local function uint_text(n)
  if n >= 0 then return string.format("%d", n) end
  local q = (n >> 1) // 5 -- n / 10, unsigned
  return string.format("%d", q) .. string.format("%d", n - q * 10)
end
R.uint_text = uint_text

--- A map key's text as the integer it is, or the text: a uint above 2^63 as
--- its 64-bit pattern (dgtlrift/cddlc#500).
function R.int_key(k)
  if not k:match("^-?%d+$") then return k end
  local n = math.tointeger(tonumber(k))
  if n and string.format("%d", n) == k then return n end
  if k:sub(1, 1) == "-" or #k > 20 then return k end
  local v = 0
  for i = 1, #k do v = v * 10 + (k:byte(i) - 48) end -- wraps, mod 2^64
  if uint_text(v) == k then return v end
  return k
end

local JSON_ESC = { ['"'] = '\\"', ["\\"] = "\\\\", ["\n"] = "\\n", ["\r"] = "\\r", ["\t"] = "\\t", ["\b"] = "\\b", ["\f"] = "\\f" }

local function json_quote(s)
  return '"' .. s:gsub('[\0-\31"\\]', function(c) return JSON_ESC[c] or string.format("\\u%04x", c:byte()) end) .. '"'
end

--- A float as Python writes it (`1.5`, `0.0`, `1e+16`), so every language's
--- report agrees.
local function float_text(f)
  if f ~= f then return "nan" end
  if f == math.huge then return "inf" end
  if f == -math.huge then return "-inf" end
  if f == 0 then return (1 / f < 0) and "-0.0" or "0.0" end
  local a, e = math.abs(f)
  for p = 0, 16 do
    e = string.format("%." .. p .. "e", a)
    if tonumber(e) == a then break end
  end
  local mant, exp = e:match("^([%d.]+)e([-+]%d+)$")
  exp = math.tointeger(tonumber(exp))
  local digits = mant:gsub("%.", "")
  local sign = f < 0 and "-" or ""
  if exp >= -4 and exp < 16 then
    local point = exp + 1
    local s
    if point <= 0 then s = "0." .. string.rep("0", -point) .. digits
    elseif point >= #digits then s = digits .. string.rep("0", point - #digits) .. ".0"
    else s = digits:sub(1, point) .. "." .. digits:sub(point + 1) end
    return sign .. s
  end
  local m = #digits == 1 and digits or (digits:sub(1, 1) .. "." .. digits:sub(2))
  return string.format("%s%se%s%02d", sign, m, exp < 0 and "-" or "+", math.abs(exp))
end
R.float_text = float_text

--- An item in short diagnostic notation, as every language's report writes it.
local function diag(item)
  local k = item.k
  if k == "uint" then return uint_text(item.v) end
  if k == "nint" then return string.format("%d", item.v) end
  if k == "float" then return float_text(item.v) end
  if k == "bool" then return tostring(item.v) end
  if k == "null" then return item.undefined and "undefined" or "null" end
  if k == "text" then
    local s, cut = item.v, utf8.offset(item.v, 33)
    local more = cut ~= nil and cut <= #s
    if more then s = s:sub(1, cut - 1) end
    return '"' .. s:gsub('[\\"]', "\\%0") .. (more and '..."' or '"')
  end
  if k == "bytes" then
    local hex = item.v:sub(1, 16):gsub(".", function(c) return string.format("%02x", c:byte()) end)
    return "h'" .. hex .. (#item.v > 16 and "...'" or "'")
  end
  if k == "array" then return "array(" .. #item.v .. ")" end
  if k == "map" then return "map(" .. #item.v .. ")" end
  if k == "tag" then return uint_text(item.n) .. "(" .. diag(item.v) .. ")" end
  return "?"
end
R.diag = diag

--- A map key as a step: `.name`, `["a b"]` (a JSON string), or `[1]`.
local function key_seg(key)
  if type(key) ~= "table" then key = { k = "text", v = key } end
  if key.k == "text" then
    if key.v:match("^[A-Za-z_][A-Za-z0-9_-]*$") then return "." .. key.v end
    return "[" .. json_quote(key.v) .. "]"
  end
  return "[" .. diag(key) .. "]"
end

-- The path to `target` within `item`, the item at that path (its tags
-- included), and, for a key, its value.
local function find(item, target, path, outer)
  if item == target then return path, outer end
  if item.k == "tag" then return find(item.v, target, path, outer) end
  if item.k == "array" then
    for i, x in ipairs(item.v) do
      local p, o, v = find(x, target, path .. "[" .. (i - 1) .. "]", x)
      if p then return p, o, v end
    end
  elseif item.k == "map" then
    for _, e in ipairs(item.v) do
      if e[1] == target then return path .. key_seg(e[1]), e[2], e[2] end
      local p, o, v = find(e[2], target, path .. key_seg(e[1]), e[2])
      if p then return p, o, v end
    end
  end
end

--- Why a decode raised `err`: a table with `path` from the root to the item
--- that failed (`$.readings[1].value`), its byte `offset` (CBOR), the item
--- `found` (diagnostic notation), what was `expected`, and whether it broke a
--- `constraint` (an item of the right type that breaks a control, `.le 9`).
--- nil when `err` isn't a decode failure.
function M.decode_error(err)
  local f = failure
  if f == nil or f.msg ~= err then
    local text = tostring(err)
    if text:find("^cbor: ") or text:find("^json: ") then
      return { path = "$", found = text, expected = "well-formed " .. (text:find("^cbor") and "CBOR" or "JSON"), constraint = false, message = text }
    end
    return nil
  end
  local r = { path = "$", expected = f.expected, constraint = f.constraint, message = f.msg }
  if f.item == nil then return r end
  local path, outer, value
  if root then path, outer, value = find(root, f.item, "$", root) end
  local item = value or f.item
  -- A wrong tag is the whole item; otherwise what didn't match, a tag's content.
  if not tostring(f.expected):find("^tag ") then
    while item.k == "tag" do item = item.v end
  end
  r.path = path or "$"
  r.offset = offsets[outer or f.item]
  r.found = diag(item)
  return r
end
"#;

/// CBOR (RFC 8949): definite lengths, maps in the order given, float32 and
/// float64 at their own widths, tags kept.
pub const CBOR: &str = r#"
-- ── CBOR codec ────────────────────────────────────────────────────────────────

R.is_json = false
local spack, sunpack, schar = string.pack, string.unpack, string.char

function R.tag(n, item) return { k = "tag", n = n, v = item } end

function R.untag(item, n, at)
  if item.k ~= "tag" or item.n ~= n then fail(at, "expected CBOR tag " .. n, item, "tag " .. n) end
  return item.v
end

function R.as_bytes(item, at)
  last = item
  if item.k ~= "bytes" then mismatch(at, "a byte string", item) end
  return item.v
end

-- An item head: major type and its (unsigned) argument.
local function head(major, n)
  local m = major << 5
  if math.ult(n, 24) then return schar(m | n) end
  if math.ult(n, 0x100) then return schar(m | 24, n) end
  if math.ult(n, 0x10000) then return schar(m | 25) .. spack(">I2", n) end
  if math.ult(n, 0x100000000) then return schar(m | 26) .. spack(">I4", n) end
  return schar(m | 27) .. spack(">i8", n) -- the 64-bit pattern
end

-- Whether a's bytes come before b's (string comparison follows the locale).
local function bytes_less(a, b)
  for i = 1, math.min(#a, #b) do
    local x, y = a:byte(i), b:byte(i)
    if x ~= y then return x < y end
  end
  return #a < #b
end

local function enc(item, out)
  local k = item.k
  if k == "uint" then
    out[#out + 1] = head(0, item.v)
  elseif k == "nint" then
    out[#out + 1] = head(1, -1 - item.v)
  elseif k == "float" then
    if item.w == 16 and item.bits then out[#out + 1] = "\xf9" .. spack(">I2", item.bits)
    elseif item.w == 32 then out[#out + 1] = "\xfa" .. spack(">f", item.v)
    else out[#out + 1] = "\xfb" .. spack(">d", item.v) end
  elseif k == "bool" then
    out[#out + 1] = item.v and "\xf5" or "\xf4"
  elseif k == "null" then
    out[#out + 1] = item.undefined and "\xf7" or "\xf6"
  elseif k == "text" then
    out[#out + 1] = head(3, #item.v)
    out[#out + 1] = item.v
  elseif k == "bytes" then
    out[#out + 1] = head(2, #item.v)
    out[#out + 1] = item.v
  elseif k == "array" then
    out[#out + 1] = head(4, #item.v)
    for _, x in ipairs(item.v) do enc(x, out) end
  elseif k == "map" then
    out[#out + 1] = head(5, #item.v)
    -- dCBOR: the entries in the order of their encoded keys (dgtlrift/cddlc#506).
    local es = R.dcbor and {} or nil
    for _, p in ipairs(item.v) do
      local o = es and {} or out
      -- A key is text, or an integer key as an item (dgtlrift/cddlc#176).
      if type(p[1]) == "table" then
        enc(p[1], o)
      else
        o[#o + 1] = head(3, #p[1])
        o[#o + 1] = p[1]
      end
      if es then
        local key = table.concat(o)
        o = {}
        enc(p[2], o)
        es[#es + 1] = { key, table.concat(o) }
      else
        enc(p[2], out)
      end
    end
    if es then
      table.sort(es, function(a, b) return bytes_less(a[1], b[1]) end)
      for _, e in ipairs(es) do
        out[#out + 1] = e[1]
        out[#out + 1] = e[2]
      end
    end
  elseif k == "tag" then
    out[#out + 1] = head(6, item.n)
    enc(item.v, out)
  else
    error("cbor: cannot encode a " .. tostring(k), 0)
  end
end

--- An item as CBOR bytes.
function R.encode(item)
  local out = {}
  enc(item, out)
  return table.concat(out)
end

local function need(s, pos, n)
  if pos + n - 1 > #s then error("cbor: unexpected end of input", 0) end
end

local function read_arg(s, pos, ai)
  if ai < 24 then return ai, pos end
  if ai == 24 then need(s, pos, 1) return s:byte(pos), pos + 1 end
  if ai == 25 then need(s, pos, 2) return sunpack(">I2", s, pos) end
  if ai == 26 then need(s, pos, 4) return sunpack(">I4", s, pos) end
  if ai == 27 then need(s, pos, 8) return sunpack(">i8", s, pos) end
  error("cbor: invalid additional information " .. ai, 0)
end

local function half(h)
  local e, m = (h >> 10) & 0x1f, h & 0x3ff
  local v
  if e == 0 then v = m * 2.0 ^ -24
  elseif e == 31 then v = (m == 0) and math.huge or (0.0 / 0.0)
  else v = (m + 1024) * 2.0 ^ (e - 25) end
  if h & 0x8000 ~= 0 then v = -v end
  return v
end

--- `x`'s IEEE 754 half-precision bits, rounded to nearest even (by way of its
--- float32 bits: Lua 5.3 has no math.frexp).
local function half_bits(x)
  local f = sunpack(">I4", spack(">f", x))
  local sign = (f >> 16) & 0x8000
  local exp, mant = (f >> 23) & 0xff, f & 0x7fffff
  if exp == 0xff then return sign | 0x7c00 | ((mant ~= 0) and 0x200 or 0) end
  local e = exp - 127 + 15
  if e >= 0x1f then return sign | 0x7c00 end
  if e <= 0 then
    if e < -10 then return sign end
    mant = mant | 0x800000
    local shift = 14 - e
    local h, rem, halfway = mant >> shift, mant & ((1 << shift) - 1), 1 << (shift - 1)
    if rem > halfway or (rem == halfway and h & 1 == 1) then h = h + 1 end
    return sign | h
  end
  local h, rem = (e << 10) | (mant >> 13), mant & 0x1fff
  if rem > 0x1000 or (rem == 0x1000 and h & 1 == 1) then h = h + 1 end
  return sign | h
end

--- A float16 member: written as a CBOR float16 (dgtlrift/cddlc#137).
function R.f16(x)
  local b = half_bits(R.tofloat(x))
  return { k = "float", v = half(b), w = 16, bits = b }
end

local dec

-- A byte or text string, definite or in chunks.
local function read_string(s, pos, major, ai)
  if ai == 31 then
    local parts = {}
    while true do
      need(s, pos, 1)
      local ib = s:byte(pos)
      if ib == 0xff then return table.concat(parts), pos + 1 end
      if ib >> 5 ~= major then error("cbor: invalid chunk in an indefinite-length string", 0) end
      local part
      part, pos = read_string(s, pos + 1, major, ib & 31)
      parts[#parts + 1] = part
    end
  end
  local n
  n, pos = read_arg(s, pos, ai)
  if n < 0 then error("cbor: string too long", 0) end
  need(s, pos, n)
  return s:sub(pos, pos + n - 1), pos + n
end

local function dec_item(s, pos, depth)
  if depth > 64 then error("cbor: nesting too deep", 0) end
  need(s, pos, 1)
  local ib = s:byte(pos)
  pos = pos + 1
  local major, ai = ib >> 5, ib & 31
  if major == 0 then
    local n
    n, pos = read_arg(s, pos, ai)
    return { k = "uint", v = n }, pos
  elseif major == 1 then
    local n
    n, pos = read_arg(s, pos, ai)
    if n < 0 then error("cbor: negative integer out of range", 0) end
    return { k = "nint", v = -1 - n }, pos
  elseif major == 2 or major == 3 then
    local str
    str, pos = read_string(s, pos, major, ai)
    if major == 3 then
      if not utf8.len(str) then error("cbor: text is not valid UTF-8", 0) end
      return { k = "text", v = str }, pos
    end
    return { k = "bytes", v = str }, pos
  elseif major == 4 or major == 5 then
    local items = {}
    local n
    if ai == 31 then n = -1 else n, pos = read_arg(s, pos, ai) end
    local i = 0
    while true do
      if n < 0 then
        need(s, pos, 1)
        if s:byte(pos) == 0xff then pos = pos + 1 break end
      elseif i == n then
        break
      end
      i = i + 1
      if major == 4 then
        items[i], pos = dec(s, pos, depth + 1)
      else
        local key, val
        key, pos = dec(s, pos, depth + 1)
        val, pos = dec(s, pos, depth + 1)
        items[i] = { key, val }
      end
    end
    return { k = major == 4 and "array" or "map", v = items }, pos
  elseif major == 6 then
    local n, inner
    n, pos = read_arg(s, pos, ai)
    inner, pos = dec(s, pos, depth + 1)
    return { k = "tag", n = n, v = inner }, pos
  end
  if ai == 20 then return { k = "bool", v = false }, pos end
  if ai == 21 then return { k = "bool", v = true }, pos end
  if ai == 22 then return { k = "null" }, pos end
  -- `undefined` reads as null, and is written back as itself (dgtlrift/cddlc#178).
  if ai == 23 then return { k = "null", undefined = true }, pos end
  -- A float16 keeps its bits, so it's written back as it was.
  if ai == 25 then need(s, pos, 2) local h = sunpack(">I2", s, pos) return { k = "float", v = half(h), w = 16, bits = h }, pos + 2 end
  if ai == 26 then need(s, pos, 4) local f = sunpack(">f", s, pos) return { k = "float", v = f, w = 32 }, pos + 4 end
  if ai == 27 then need(s, pos, 8) local d = sunpack(">d", s, pos) return { k = "float", v = d, w = 64 }, pos + 8 end
  error("cbor: unsupported simple value " .. ai, 0)
end

-- Each item's byte offset (`offsets`, above).
dec = function(s, pos, depth)
  local item, after = dec_item(s, pos, depth)
  offsets[item] = pos - 1
  return item, after
end

--- CBOR bytes as an item.
function R.decode(s)
  if type(s) ~= "string" then error("cbor: expected a string of bytes", 0) end
  R.set_root(nil)
  local item, pos = dec(s, 1, 0)
  R.set_root(item)
  if pos <= #s then
    -- The rest, at its offset: not in the item, so its path is the root.
    local ok, rest = pcall(dec, s, pos, 0)
    R.fail("cbor", "trailing data after the value", ok and rest or { k = "bytes", v = s:sub(pos), p = pos - 1 }, "the end of the input")
  end
  return item
end
"#;

/// JSON (RFC 8259): byte strings are base64url text without padding, and JSON
/// has no tags.
pub const JSON: &str = r#"
-- ── JSON codec ────────────────────────────────────────────────────────────────

-- JSON's bytes are base64url text, and a float may be written as an integer.
R.is_json = true
local spack, sunpack = string.pack, string.unpack

--- JSON has no tags: the item is written as is.
function R.tag(_, item) return item end

--- JSON has no tags: the item is read as is.
function R.untag(item) return item end

local B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
local B64INV = {}
for i = 1, 64 do B64INV[B64:byte(i)] = i - 1 end

local function b64url(s)
  local out = {}
  for i = 1, #s, 3 do
    local a, b, c = s:byte(i, i + 2)
    local n = (a << 16) | ((b or 0) << 8) | (c or 0)
    local chars = 2 + (b and 1 or 0) + (c and 1 or 0)
    for j = 1, chars do
      local x = (n >> (18 - 6 * (j - 1))) & 63
      out[#out + 1] = B64:sub(x + 1, x + 1)
    end
  end
  return table.concat(out)
end

local function unb64url(s, at)
  s = s:gsub("=+$", "")
  local out, bits, nbits = {}, 0, 0
  for i = 1, #s do
    local x = B64INV[s:byte(i)]
    if x == nil then fail(at, "invalid base64url") end
    bits, nbits = ((bits << 6) | x) & 0xffffff, nbits + 6
    if nbits >= 8 then
      nbits = nbits - 8
      out[#out + 1] = string.char((bits >> nbits) & 0xff)
    end
  end
  if nbits >= 6 then fail(at, "invalid base64url length") end
  return table.concat(out)
end

--- Bytes are base64url text in JSON.
function R.bytes(s) return { k = "text", v = b64url(s) } end

function R.as_bytes(item, at)
  last = item
  if item.k ~= "text" then mismatch(at, "base64url text", item) end
  return unb64url(item.v, at)
end

local ESC = { ['"'] = '\\"', ["\\"] = "\\\\", ["\b"] = "\\b", ["\f"] = "\\f", ["\n"] = "\\n", ["\r"] = "\\r", ["\t"] = "\\t" }

local function json_str(s)
  return '"' .. s:gsub('[%c"\\]', function(c) return ESC[c] or string.format("\\u%04x", c:byte()) end) .. '"'
end

local function fmt_uint(n)
  if n >= 0 then return string.format("%d", n) end
  local q = (n >> 1) // 5 -- n / 10, unsigned
  return string.format("%d", q) .. string.format("%d", n - q * 10)
end

-- The shortest decimal that reads back as the same float (float32 or float64).
local function fmt_float(x, w)
  if x ~= x or x == math.huge or x == -math.huge then error("json: cannot encode " .. tostring(x), 0) end
  local s
  if w == 32 then
    x = sunpack(">f", spack(">f", x))
    for p = 6, 9 do
      s = string.format("%." .. p .. "g", x)
      if sunpack(">f", spack(">f", tonumber(s))) == x then break end
    end
  else
    for p = 15, 17 do
      s = string.format("%." .. p .. "g", x)
      if tonumber(s) == x then break end
    end
  end
  if not s:find("[.eE]") then s = s .. ".0" end
  return s
end

local function enc(item, out)
  local k = item.k
  if k == "uint" then
    out[#out + 1] = fmt_uint(item.v)
  elseif k == "nint" then
    out[#out + 1] = string.format("%d", item.v)
  elseif k == "float" then
    out[#out + 1] = fmt_float(item.v, item.w)
  elseif k == "bool" then
    out[#out + 1] = item.v and "true" or "false"
  elseif k == "null" then
    out[#out + 1] = "null"
  elseif k == "text" then
    out[#out + 1] = json_str(item.v)
  elseif k == "array" then
    out[#out + 1] = "["
    for i, x in ipairs(item.v) do
      if i > 1 then out[#out + 1] = "," end
      enc(x, out)
    end
    out[#out + 1] = "]"
  elseif k == "map" then
    out[#out + 1] = "{"
    for i, p in ipairs(item.v) do
      if i > 1 then out[#out + 1] = "," end
      -- A key is text, or a text item as `decode` reads it (an `any`'s maps,
      -- dgtlrift/cddlc#178).
      out[#out + 1] = json_str(type(p[1]) == "table" and p[1].v or p[1])
      out[#out + 1] = ":"
      enc(p[2], out)
    end
    out[#out + 1] = "}"
  else
    error("json: cannot encode a " .. tostring(k), 0)
  end
end

--- An item as JSON text.
function R.encode(item)
  local out = {}
  enc(item, out)
  return table.concat(out)
end

local function ws(s, pos) return s:find("[^ \t\r\n]", pos) or #s + 1 end

local function jerr(msg, pos) error("json: " .. msg .. " at byte " .. pos, 0) end

local function read_string(s, pos)
  local out = {}
  pos = pos + 1
  while true do
    local c = s:sub(pos, pos)
    if c == "" then jerr("unterminated string", pos) end
    if c == '"' then return table.concat(out), pos + 1 end
    if c:byte() < 0x20 then jerr("control character in string", pos) end
    if c == "\\" then
      local e = s:sub(pos + 1, pos + 1)
      local simple = ({ ['"'] = '"', ["\\"] = "\\", ["/"] = "/", b = "\b", f = "\f", n = "\n", r = "\r", t = "\t" })[e]
      if simple then
        out[#out + 1] = simple
        pos = pos + 2
      elseif e == "u" then
        local cp = tonumber(s:sub(pos + 2, pos + 5), 16)
        if not cp then jerr("invalid \\u escape", pos) end
        pos = pos + 6
        if cp >= 0xd800 and cp <= 0xdbff and s:sub(pos, pos + 1) == "\\u" then
          local lo = tonumber(s:sub(pos + 2, pos + 5), 16)
          if lo and lo >= 0xdc00 and lo <= 0xdfff then
            cp = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00)
            pos = pos + 6
          end
        end
        out[#out + 1] = utf8.char(cp)
      else
        jerr("invalid escape", pos)
      end
    else
      out[#out + 1] = c
      pos = pos + 1
    end
  end
end

local U64MAX = "18446744073709551615"

local function read_number(s, pos)
  local int = s:match("^-?%d+", pos)
  if not int then jerr("invalid value", pos) end
  local p = pos + #int
  local frac = s:match("^%.%d+", p) or ""
  p = p + #frac
  local exp = s:match("^[eE][-+]?%d+", p) or ""
  p = p + #exp
  if frac ~= "" or exp ~= "" then
    return { k = "float", v = tonumber(int .. frac .. exp), w = 64 }, p
  end
  local n = math.tointeger(tonumber(int))
  if n and string.format("%d", n) == int then return R.int(n), p end
  if int:sub(1, 1) == "-" or #int > #U64MAX or (#int == #U64MAX and int > U64MAX) then
    jerr("integer out of range", pos)
  end
  n = 0
  for i = 1, #int do n = n * 10 + (int:byte(i) - 48) end -- wraps to the 64-bit pattern
  return { k = "uint", v = n }, p
end

local function dec(s, pos, depth)
  if depth > 64 then jerr("nesting too deep", pos) end
  pos = ws(s, pos)
  local c = s:sub(pos, pos)
  if c == "{" then
    local pairs_ = {}
    pos = ws(s, pos + 1)
    if s:sub(pos, pos) == "}" then return { k = "map", v = pairs_ }, pos + 1 end
    while true do
      pos = ws(s, pos)
      if s:sub(pos, pos) ~= '"' then jerr("expected a member name", pos) end
      local key, val
      key, pos = read_string(s, pos)
      pos = ws(s, pos)
      if s:sub(pos, pos) ~= ":" then jerr("expected ':'", pos) end
      val, pos = dec(s, pos + 1, depth + 1)
      pairs_[#pairs_ + 1] = { { k = "text", v = key }, val }
      pos = ws(s, pos)
      local d = s:sub(pos, pos)
      if d == "}" then return { k = "map", v = pairs_ }, pos + 1 end
      if d ~= "," then jerr("expected ',' or '}'", pos) end
      pos = pos + 1
    end
  elseif c == "[" then
    local items = {}
    pos = ws(s, pos + 1)
    if s:sub(pos, pos) == "]" then return { k = "array", v = items }, pos + 1 end
    while true do
      items[#items + 1], pos = dec(s, pos, depth + 1)
      pos = ws(s, pos)
      local d = s:sub(pos, pos)
      if d == "]" then return { k = "array", v = items }, pos + 1 end
      if d ~= "," then jerr("expected ',' or ']'", pos) end
      pos = pos + 1
    end
  elseif c == '"' then
    local str
    str, pos = read_string(s, pos)
    return { k = "text", v = str }, pos
  elseif s:sub(pos, pos + 3) == "true" then
    return { k = "bool", v = true }, pos + 4
  elseif s:sub(pos, pos + 4) == "false" then
    return { k = "bool", v = false }, pos + 5
  elseif s:sub(pos, pos + 3) == "null" then
    return { k = "null" }, pos + 4
  end
  return read_number(s, pos)
end

--- JSON text as an item.
function R.decode(s)
  if type(s) ~= "string" then error("json: expected a string", 0) end
  R.set_root(nil)
  local item, pos = dec(s, 1, 0)
  R.set_root(item)
  if ws(s, pos) <= #s then jerr("trailing data after the value", pos) end
  return item
end
"#;
