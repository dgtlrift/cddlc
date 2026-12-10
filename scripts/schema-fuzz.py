#!/usr/bin/env python3
"""Random round-trip testing against any CDDL schema (dgtlrift/cddlc#281).

    scripts/schema-fuzz.py --cddl /path/outside/repo/product.cddl
        [--include-dir DIR] [--langs cpp,csharp,python,php,go,java,java-ee,nodejs,...] [--types T1,T2]
        [--seed N] [--count N] [--work DIR] [--redact]

The schema can be anywhere, including a proprietary one kept outside this
repository: it is only read from the path given. Nothing is copied into the
source tree. The work directory is a new temporary one by default; one
inside the repository must be under target/, which git ignores.

For each language:
  1. `cddlc generate` the library and its reference application, and build
     it. A refusal is a schema finding; a build failure, a generated-code one.
For each type every language has, from `cddlc sample --seed N --count N`
(random values that validate against the schema, from cddlc itself):
  2. each language decodes each value and encodes it again (`refapp batch`);
  3. bytes that aren't the original data are checked with `cddlc validate`;
  4. every other language decodes each language's bytes.

Each failure is classified by where it happened, with what's needed to
replay and diagnose it, in DIR/report.md and DIR/report.json:

  generate          cddlc refused the schema, or warned           the schema, or a cddlc limitation
  build             the generated code didn't compile             the generated code
  start             the reference app built, but doesn't run      the generated code, or its runtime library
  no-types          no type to fuzz (nothing every language has,  the run's options, or the generated code
                    or none of --types)
  sample            cddlc couldn't make a valid value of a type   the schema, or cddlc's sampler
  decode            a valid value didn't decode                   the deserializer, or its runtime library
  encode            a decoded value didn't encode                 the serializer, or its runtime library
  invalid-output    the bytes written fail `cddlc validate`       the serializer
  changed           decoded and encoded, but the data changed     the serializer or the deserializer
  interop           one language's bytes don't decode the same in another
  every-language    every language fails the same value           likely the schema or cddlc: something
                                                                  cddlc should have warned about

`--redact` also writes report-redacted.md / .json: classes, languages,
seeds and the shape of each path, without type or member names, values,
bytes or messages, for sharing in a public issue.

Exit: 0 when nothing failed, 1 when there are findings, 2 on a usage error.
Needs cbor2 and each language's toolchain.
"""

import argparse
import importlib.util
import io
import json
import os
import random
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
cbor2 = None  # refapp-matrix.py's, once ensure_cbor2() has it
_spec = importlib.util.spec_from_file_location("refapp_matrix", ROOT / "scripts" / "refapp-matrix.py")
rm = importlib.util.module_from_spec(_spec)
sys.dont_write_bytecode = True
_spec.loader.exec_module(rm)

LIKELY = {
    "generate": "the schema, or a cddlc limitation for this language",
    "build": "the generated code (it doesn't compile)",
    "start": "the generated code or its runtime library: the reference app built, but doesn't run",
    "no-types": "the run: no type to fuzz (a --types name that isn't in the schema, or no type every language has)",
    "sample": "the schema (a type with no valid value), or cddlc's sampler",
    "decode": "the deserializer, or its runtime library",
    "encode": "the serializer, or its runtime library",
    "invalid-output": "the serializer: it wrote bytes the schema rejects",
    "changed": "the serializer or the deserializer: the data changed on the way through",
    "interop": "the decoding language's deserializer, or the encoding language's serializer",
    "every-language": "likely the schema or cddlc: every language fails this value, which cddlc should have warned about",
}


def run(cmd, **kw):
    # An application's output that isn't UTF-8 (a message quoting the bytes it
    # read) is reported, not a crash of the script.
    return subprocess.run(cmd, capture_output=True, text=True, errors="replace", **kw)


def list_types(apps, wanted, finding):
    """The types to fuzz: those every app lists, of `wanted` if it names any.

    An app that fails to list its types, or lists none, built but doesn't
    run: a `start` finding, and that language is removed from `apps`. No type
    left is a `no-types` finding, not a run of 0 values that passes
    (dgtlrift/cddlc#296)."""
    known, listed = None, {}
    for lang, app in list(apps.items()):
        r = run(app[0] + ["types"], env=app[1])
        names = set(r.stdout.split())
        if r.returncode or not names:
            env = f"PYTHONPATH={app[1]['PYTHONPATH']} " if app[1] else ""
            why = f"exit code {r.returncode}" if r.returncode else "it listed no types"
            finding("start", language=lang, message=f"`types`: {why}\n{(r.stderr or r.stdout).strip()[-4000:]}",
                    replay=f"{env}{' '.join(app[0])} types")
            del apps[lang]
            continue
        listed[lang] = names
        known = names if known is None else known & names
    if not apps:
        return []
    kinds = sorted(t for t in known if not wanted or t in wanted)
    if not kinds:
        asked = f" of those asked for ({', '.join(wanted)})" if wanted else ""
        each = "; ".join(f"{l}: {', '.join(sorted(n))}" for l, n in listed.items())
        finding("no-types", message=f"no type{asked} that every language has. Each lists: {each}")
    return kinds


def split_sequence(data):
    """The items of a CBOR sequence, as bytes."""
    items, fp = [], io.BytesIO(data)
    dec = cbor2.CBORDecoder(fp, semantic_decoders=rm._RAW_TAGS)
    while fp.tell() < len(data):
        start = fp.tell()
        dec.decode()
        items.append(data[start:fp.tell()])
    return items


def diag(data):
    """Short diagnostic notation of an item, for the report."""
    try:
        return repr(rm.loads(data))[:400]
    except Exception as e:  # not well-formed
        return f"(not well-formed: {e})"


def validates(cddlc, schema, includes, kind, data, work):
    path = work / "validate.cbor"
    path.write_bytes(data)
    r = run([cddlc, "validate", "--cddl", str(schema), "--type", kind, "--cbor", str(path)] + includes)
    return r.returncode == 0, (r.stdout + r.stderr).strip()


def validate_many(cddlc, schema, includes, kind, outputs, folder):
    """`cddlc validate` of many items in one call: {name: (ok, message)}."""
    folder.mkdir(parents=True, exist_ok=True)
    paths = {}
    for name, data in outputs.items():
        p = folder / f"{name}.cbor"
        p.write_bytes(data)
        paths[str(p)] = name
    if not paths:
        return {}
    args = [a for p in paths for a in ("--cbor", p)]
    r = run([cddlc, "validate", "--cddl", str(schema), "--type", kind] + args + includes)
    result, current = {}, None
    for line in r.stdout.splitlines() + r.stderr.splitlines():
        path, sep, rest = line.partition(": ")
        if sep and path in paths:
            current = paths[path]
            result[current] = (rest.startswith("OK"), rest)
        elif current is not None and line.startswith("  "):
            ok, msg = result[current]
            result[current] = (ok, msg + "; " + line.strip())
    for name in outputs:
        result.setdefault(name, (False, "no result from cddlc validate"))
    return result


# Languages whose reference app builds values with the generated types
# (`cddlc sample --as LANG`, `refapp fill`): the serializer goes first.
FILL_LANGS = {"python", "csharp", "cpp", "php"}


def fill_values(lang, cmd, work):
    """Where a language's values go, how to make them part of its app, and the
    fill command: Python and PHP read them at run time; C# and C++ compile them in."""
    if lang == "python":
        values = work / "values.python.py"
        return values, None, cmd + ["fill", "--values", str(values)]
    if lang == "php":
        values = work / "values.php.php"
        return values, None, cmd + ["fill", "--values", str(values)]
    if lang == "csharp":
        refapp = Path(cmd[1]).parent.parent
        rebuild = [["dotnet", "build", str(refapp), "-c", "Release", "--nologo", "-v", "q", "-o", str(refapp / "out")]]
        return refapp / "RefAppValues.cs", rebuild, cmd + ["fill"]
    if lang == "cpp":
        pkg = Path(cmd[0]).parent.parent
        # refapp.cpp includes the values only when they're there: touched, so
        # it's compiled again with them.
        rebuild = [["touch", str(pkg / "test" / "refapp.cpp")],
                   ["cmake", "--build", str(pkg / "build"), "--target", "refapp"]]
        return pkg / "test" / "refapp_values.hpp", rebuild, cmd + ["fill"]
    raise ValueError(lang)


def fill_stage(a, schema, includes, seed, apps, kinds, work, finding, stats):
    """Values built with each language's generated types, encoded, decoded and
    compared with what they were built as; their bytes checked with `cddlc
    validate` and decoded by every other language (dgtlrift/cddlc#281)."""
    for lang in [l for l in apps if l in FILL_LANGS]:
        cmd, env = apps[lang]
        values, rebuild, fill_cmd = fill_values(lang, cmd, work)
        args = [a.cddlc, "sample", "--cddl", str(schema), "--seed", str(seed), "--count", str(a.count),
                "--as", lang, "-o", str(values)] + includes
        if len(kinds) == 1:
            args += ["--type", kinds[0]]
        if run(args).returncode or not values.exists():
            continue
        stats["not-expressible"] += values.read_text().count("can't be written")
        built = True
        for step in rebuild or []:
            b = run(step)
            if b.returncode:
                # The values didn't compile: cddlc wrote code the generated
                # types don't take.
                finding("build", language=lang, stage="fill", message=(b.stdout + b.stderr)[-4000:],
                        replay={"values": " ".join(args), "build": " ".join(step)})
                built = False
                break
        if not built:
            continue
        r = run(fill_cmd, env=env)
        by_kind = {}
        for line in r.stdout.splitlines():
            try:
                rep = json.loads(line)
            except json.JSONDecodeError:
                continue
            if rep.get("type") in kinds:
                by_kind.setdefault(rep["type"], []).append(rep)
        if r.returncode not in (0, 1) and not by_kind:
            finding("encode", language=lang, stage="fill", message=(r.stderr or r.stdout)[-3000:])
            continue
        for kind, reps in by_kind.items():
            stats["filled"] += len(reps)
            outputs = {}
            for rep in reps:
                stats["runs"] += 1
                s = rep.get("seed")
                base = dict(language=lang, stage="fill", type=kind, seed=s, report=rep,
                            replay={"values": " ".join(args), "fill": f"{' '.join(fill_cmd)} --type {kind}"})
                out = bytes.fromhex(rep["output"]) if rep.get("output") else None
                if out is not None:
                    outputs[str(s)] = out
                    base.update(output=out.hex(), output_value=diag(out))
                outcome = rep.get("outcome")
                if outcome == "encode-error":
                    finding("encode", **base, message=rep.get("error", {}).get("message"))
                elif outcome == "decode-error":
                    finding("decode", **base, message="its own bytes: " + str(rep.get("error", {}).get("message")))
                elif outcome == "changed":
                    err = rep.get("error", {})
                    finding("changed", **base, message=f"{err.get('message')}\ndecoded {err.get('decoded')}")
            # The bytes the serializer wrote must be valid for the schema.
            checked = validate_many(a.cddlc, schema, includes, kind, outputs, work / "fill" / lang / kind)
            for name, (ok, msg) in checked.items():
                if not ok:
                    finding("invalid-output", language=lang, stage="fill", type=kind, seed=int(name),
                            output=outputs[name].hex(), output_value=diag(outputs[name]), message=msg)
            valid = {n: b for n, b in outputs.items() if checked.get(n, (False,))[0]}
            # Every other language decodes them.
            names = sorted(valid, key=int)
            for other, app in apps.items():
                if other == lang or not names:
                    continue
                reports = batch(app, kind, [valid[n] for n in names], work / "fill" / f"from-{lang}.{other}.{kind}.hex")
                for j, n in enumerate(names):
                    stats["runs"] += 1
                    verdict, detail = rm.classify(reports[j], valid[n])
                    if verdict not in ("ok", "equal-except-encoding"):
                        finding("interop", encoder=f"{lang} (fill)", language=other, type=kind, seed=int(n),
                                input=valid[n].hex(), value=diag(valid[n]), report=reports[j], message=detail)


def batch(app, kind, items, path):
    """Each item through one language's app: its reports, by index."""
    path.write_text("\n".join(i.hex() for i in items) + "\n")
    cmd, env = app
    r = run(cmd + ["batch", "--type", kind, "--in", str(path)], env=env)
    reports = {}
    for line in r.stdout.splitlines():
        try:
            rep = json.loads(line)
            reports[rep["index"]] = rep
        except (json.JSONDecodeError, KeyError):
            continue
    for i in range(len(items)):
        reports.setdefault(i, {"outcome": "crash", "error": {"message": (r.stderr or r.stdout)[-800:] or "no report"}})
    return reports

# ── Shrinking ────────────────────────────────────────────────────────────────
#
# A failing value is reduced to a smaller one that still validates and still
# fails the same way in the same language: what's left is the part that
# matters. The value is parsed into a small CBOR tree, not cbor2's values, so
# a float keeps its width (a float32 member's value must stay 4 bytes).


def _head(data, pos):
    ib = data[pos]
    major, info = ib >> 5, ib & 31
    if info < 24:
        return major, info, info, pos + 1
    if info == 31:
        return major, info, None, pos + 1
    n = 1 << (info - 24)
    return major, info, int.from_bytes(data[pos + 1:pos + 1 + n], "big"), pos + 1 + n


def parse(data, pos=0):
    """(node, end): ("uint"|"nint", n), ("bytes", b), ("text", s), ("array", [..]),
    ("map", [(k, v)]), ("tag", t, node) or ("raw", bytes) for simple values
    and floats, kept as written."""
    major, info, arg, p = _head(data, pos)
    if major == 0:
        return ("uint", arg), p
    if major == 1:
        return ("nint", arg), p
    if major in (2, 3):
        if arg is None:
            chunks = b""
            while data[p] != 0xFF:
                (_, c), p = parse(data, p)
                chunks += c if isinstance(c, bytes) else c.encode()
            p += 1
        else:
            chunks, p = data[p:p + arg], p + arg
        return (("bytes", bytes(chunks)) if major == 2 else ("text", bytes(chunks).decode("utf-8", "surrogatepass"))), p
    if major == 4:
        items = []
        while (arg is None and data[p] != 0xFF) or (arg is not None and len(items) < arg):
            n, p = parse(data, p)
            items.append(n)
        return ("array", items), p + (1 if arg is None else 0)
    if major == 5:
        entries = []
        while (arg is None and data[p] != 0xFF) or (arg is not None and len(entries) < arg):
            k, p = parse(data, p)
            v, p = parse(data, p)
            entries.append((k, v))
        return ("map", entries), p + (1 if arg is None else 0)
    if major == 6:
        inner, p = parse(data, p)
        return ("tag", arg, inner), p
    return ("raw", bytes(data[pos:p])), p


def _enc_head(major, n):
    if n < 24:
        return bytes([major << 5 | n])
    for info, size in ((24, 1), (25, 2), (26, 4), (27, 8)):
        if n < 1 << (8 * size):
            return bytes([major << 5 | info]) + n.to_bytes(size, "big")
    raise ValueError(n)


def serialize(node):
    kind = node[0]
    if kind == "uint":
        return _enc_head(0, node[1])
    if kind == "nint":
        return _enc_head(1, node[1])
    if kind == "bytes":
        return _enc_head(2, len(node[1])) + node[1]
    if kind == "text":
        b = node[1].encode("utf-8", "surrogatepass")
        return _enc_head(3, len(b)) + b
    if kind == "array":
        return _enc_head(4, len(node[1])) + b"".join(serialize(n) for n in node[1])
    if kind == "map":
        return _enc_head(5, len(node[1])) + b"".join(serialize(k) + serialize(v) for k, v in node[1])
    if kind == "tag":
        return _enc_head(6, node[1]) + serialize(node[2])
    return node[1]


def smaller(node):
    """Each tree one step smaller than `node`."""
    kind = node[0]
    if kind in ("uint", "nint"):
        for n in (0, 1, node[1] // 2):
            if n < node[1]:
                yield (kind, n)
        if kind == "nint":
            yield ("uint", 0)
    elif kind in ("bytes", "text"):
        if node[1]:
            yield (kind, node[1][:0])
            yield (kind, node[1][: len(node[1]) // 2])
    elif kind == "array":
        items = node[1]
        for i in range(len(items)):
            yield ("array", items[:i] + items[i + 1:])
        for i, n in enumerate(items):
            for m in smaller(n):
                yield ("array", items[:i] + [m] + items[i + 1:])
    elif kind == "map":
        entries = node[1]
        for i in range(len(entries)):
            yield ("map", entries[:i] + entries[i + 1:])
        for i, (k, v) in enumerate(entries):
            for m in smaller(v):
                yield ("map", entries[:i] + [(k, m)] + entries[i + 1:])
            # A key too, where the map's keys aren't fixed (a table, other
            # entries): one the map has already is left out.
            for m in smaller(k):
                if all(m != other for other, _ in entries):
                    yield ("map", entries[:i] + [(m, v)] + entries[i + 1:])
    elif kind == "tag":
        for m in smaller(node[2]):
            yield ("tag", node[1], m)
    elif kind == "raw" and node[1][0] in (0xF9, 0xFA, 0xFB) and any(node[1][1:]):
        yield ("raw", node[1][:1] + bytes(len(node[1]) - 1))


def shrink(data, fails, valid, rounds=80, per_round=400):
    """The smallest value found that's valid and still `fails`, from `data`,
    one step at a time: each round, every candidate one step smaller is
    checked (`valid` and `fails` take a list of byte strings)."""
    current, _ = parse(data)
    best = data
    for _ in range(rounds):
        seen, cands = set(), []
        for c in smaller(current):
            b = serialize(c)
            if b not in seen and len(b) <= len(best):
                seen.add(b)
                cands.append((b, c))
            if len(cands) >= per_round:
                break
        if not cands:
            break
        ok = valid([b for b, _ in cands])
        cands = [x for x, v in zip(cands, ok) if v]
        if not cands:
            break
        still = fails([b for b, _ in cands])
        failing = [x for x, f in zip(cands, still) if f]
        if not failing:
            break
        best, current = min(failing, key=lambda x: (len(x[0]), x[0]))
    return best


SHRINKABLE = {"decode", "encode", "changed", "invalid-output"}


def shrink_findings(a, schema, includes, apps, findings, work, limit=10):
    """Shrinks up to `limit` single-language findings of the decode-first
    steps, in place: `shrunk` is the smallest value that fails the same way."""
    done = 0
    for f in findings:
        if done >= limit:
            break
        if f["class"] not in SHRINKABLE or f.get("stage") == "fill" or "input" not in f or f.get("language") not in apps:
            continue
        lang, kind, cls = f["language"], f["type"], f["class"]
        folder = work / "shrink" / f"{done}"
        app = apps[lang]

        def valid(items, kind=kind, folder=folder):
            res = validate_many(a.cddlc, schema, includes, kind, {str(i): b for i, b in enumerate(items)}, folder)
            return [res[str(i)][0] for i in range(len(items))]

        def fails(items, kind=kind, app=app, folder=folder, cls=cls):
            reports = batch(app, kind, items, folder / "candidates.hex")
            out = []
            for i, b in enumerate(items):
                verdict, _ = rm.classify(reports[i], b)
                if cls == "decode":
                    out.append(verdict in ("decode-error", "constraint-violation"))
                elif cls == "encode":
                    out.append(verdict == "crash")
                else:  # changed, invalid-output: the bytes came back different
                    out.append(verdict == "different")
            return out

        small = shrink(bytes.fromhex(f["input"]), fails, valid)
        if small != bytes.fromhex(f["input"]):
            f["shrunk"] = {"input": small.hex(), "value": diag(small), "bytes": len(small)}
        done += 1


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--cddl", type=Path, required=True)
    p.add_argument("--include-dir", type=Path, action="append", default=[])
    p.add_argument("--langs", default="cpp,csharp,python,php,go,java,java-ee,nodejs,rust,c,lua,dart,swift")
    p.add_argument("--types", default="")
    p.add_argument("--seed", type=int, default=None, help="first seed (default: a random one, printed)")
    p.add_argument("--count", type=int, default=50, help="values per type")
    p.add_argument("--work", type=Path)
    p.add_argument("--redact", action="store_true")
    p.add_argument("--no-shrink", action="store_true",
                   help="leave failing values as they were, not shrunk to the smallest that fails the same way")
    p.add_argument("--no-fill", action="store_true",
                   help="leave out values built with the generated types (the serializer first)")
    p.add_argument("--cddlc", default=str(ROOT / "target" / "debug" / "cddlc"))
    p.add_argument("--python", default=os.environ.get("CDDLC_PYTHON", sys.executable))
    if len(sys.argv) == 1:
        p.print_help()
        return 2
    a = p.parse_args()
    rm.ensure_cbor2(sys.argv, a.python)
    global cbor2
    cbor2 = rm.cbor2

    schema = a.cddl.resolve()
    if not schema.is_file():
        print(f"schema-fuzz: no schema at {schema}", file=sys.stderr)
        return 2
    work = (a.work or Path(tempfile.mkdtemp(prefix="cddlc-schema-fuzz-"))).resolve()
    # Keep a proprietary schema's generated code out of the source tree.
    if work.is_relative_to(ROOT) and not work.is_relative_to(ROOT / "target"):
        print(f"schema-fuzz: the work directory {work} is in the repository; use one outside it, or under target/", file=sys.stderr)
        return 2
    work.mkdir(parents=True, exist_ok=True)
    seed = a.seed if a.seed is not None else random.randrange(1 << 32)
    langs = rm.ensure_tools(a.cddlc, [l for l in a.langs.split(",") if l], a.python)
    if not langs:
        print("schema-fuzz: no language's toolchain is here (install commands above)", file=sys.stderr)
        return 2
    includes = [x for d in a.include_dir for x in ("--include-dir", str(d.resolve()))]
    print(f"schema-fuzz: {schema.name}, {', '.join(langs)}, seed {seed}, {a.count} values per type; work: {work}")

    findings = []
    stats = {"values": 0, "runs": 0, "equal-except-encoding": 0, "left-out": 0, "filled": 0, "not-expressible": 0}

    def finding(cls, **kw):
        f = {"class": cls, "likely": LIKELY[cls], **kw}
        findings.append(f)
        return f

    # 1. Generate and build each language.
    apps = {}
    for lang in langs:
        try:
            apps[lang] = rm.build(lang, schema, work, a.cddlc, a.python, [d.resolve() for d in a.include_dir])
        except SystemExit as e:
            msg = str(e)
            cls = "generate" if "generate failed" in msg else "build"
            finding(cls, language=lang, message=msg[-4000:],
                    replay=f"{a.cddlc} generate {schema} -l {rm.base_lang(lang)} --interop "
                           f"--interop-langs {rm.base_lang(lang)} {' '.join(rm.VARIANTS.get(lang, ('', []))[1])} -o OUT")
    if not apps:
        return write_reports(work, a, schema, seed, findings, stats)

    kinds = list_types(apps, [t for t in a.types.split(",") if t], finding)
    if not kinds:
        return write_reports(work, a, schema, seed, findings, stats)

    for kind in kinds:
        # 2. Random values, from cddlc.
        r = subprocess.run([a.cddlc, "sample", "--cddl", str(schema), "--type", kind, "--seed", str(seed),
                            "--count", str(a.count), "--format", "cbor"] + includes, capture_output=True)
        err = r.stderr.decode(errors="replace")
        skipped = {int(s) for s in re.findall(r"from seed (\d+)", err)}
        stats["left-out"] += len(skipped)
        if r.returncode and not r.stdout:
            # `<rule>-alt0` and the like aren't rules of their own; a real
            # type with no value is a finding.
            if "no type named" not in err:
                finding("sample", type=kind, message=err.strip()[-2000:],
                        replay=f"{a.cddlc} sample --cddl {schema} --type {kind} --seed {seed} --format diag")
            continue
        items = split_sequence(r.stdout)
        seeds = [s for s in range(seed, seed + a.count) if s not in skipped][: len(items)]
        stats["values"] += len(items)
        kdir = work / "values" / kind
        kdir.mkdir(parents=True, exist_ok=True)

        def replay(lang, s, data):
            f = kdir / f"{s}.cbor"
            f.write_bytes(data)
            cmd = " ".join(apps[lang][0])
            env = f"PYTHONPATH={apps[lang][1]['PYTHONPATH']} " if apps[lang][1] else ""
            return {
                "value": f"{a.cddlc} sample --cddl {schema} --type {kind} --seed {s} --format diag",
                "decode": f"{env}{cmd} decode --type {kind} --in {f}",
            }

        # 3. Each language decodes and encodes each value.
        outputs = {lang: {} for lang in apps}
        per_item = {i: {} for i in range(len(items))}
        for lang, app in apps.items():
            reports = batch(app, kind, items, kdir / f"items.{lang}.hex")
            for i, data in enumerate(items):
                rep = reports[i]
                stats["runs"] += 1
                verdict, detail = rm.classify(rep, data)
                per_item[i][lang] = (verdict, rep)
                if verdict == "ok":
                    outputs[lang][i] = data
                    continue
                if verdict == "equal-except-encoding":
                    stats["equal-except-encoding"] += 1
                    outputs[lang][i] = bytes.fromhex(rep["output"])
                    continue
                base = dict(language=lang, type=kind, seed=seeds[i], input=data.hex(), value=diag(data),
                            report=rep, replay=replay(lang, seeds[i], data))
                if verdict in ("decode-error", "constraint-violation"):
                    finding("decode", **base, message=detail)
                elif verdict == "crash":
                    finding("encode", **base, message=detail)
                else:
                    out = bytes.fromhex(rep.get("output", ""))
                    ok, why = validates(a.cddlc, schema, includes, kind, out, work)
                    finding("changed" if ok else "invalid-output", **base, output=out.hex(),
                            output_value=diag(out), message=detail if ok else why[-2000:])
        # The same value fails in every language: likely the schema or cddlc.
        for i, by_lang in per_item.items():
            failed = [l for l, (v, _) in by_lang.items() if v not in ("ok", "equal-except-encoding")]
            if len(apps) > 1 and len(failed) == len(apps):
                finding("every-language", type=kind, seed=seeds[i], languages=failed, input=items[i].hex(),
                        value=diag(items[i]),
                        message="; ".join(f"{l}: {rm.classify(r, items[i])[1]}" for l, (v, r) in by_lang.items()))

        # 4. Every other language decodes each language's bytes.
        for src, outs in outputs.items():
            idx = sorted(outs)
            if not idx:
                continue
            for lang, app in apps.items():
                if lang == src:
                    continue
                reports = batch(app, kind, [outs[i] for i in idx], kdir / f"from-{src}.{lang}.hex")
                for j, i in enumerate(idx):
                    stats["runs"] += 1
                    verdict, detail = rm.classify(reports[j], outs[i])
                    if verdict in ("ok", "equal-except-encoding"):
                        continue
                    finding("interop", encoder=src, language=lang, type=kind, seed=seeds[i], input=outs[i].hex(),
                            value=diag(outs[i]), report=reports[j], message=detail,
                            replay=replay(lang, seeds[i], outs[i]))

    # Each single-language failure of the steps above, at its smallest.
    if not a.no_shrink:
        shrink_findings(a, schema, includes, apps, findings, work)

    # 5. The serializer first: values built with each language's types.
    if not a.no_fill:
        fill_stage(a, schema, includes, seed, apps, kinds, work, finding, stats)

    return write_reports(work, a, schema, seed, findings, stats)


def redact(findings):
    """Classes, languages, seeds and the shape of each path: no names, values,
    bytes or messages."""
    names, types = {}, {}

    def shape(path):
        def sub(m):
            return f".m{names.setdefault(m.group(0), len(names) + 1)}"
        return re.sub(r'\.[A-Za-z_][A-Za-z0-9_-]*|\["(?:[^"\\]|\\.)*"\]', sub, path or "")

    out = []
    for f in findings:
        r = {k: f[k] for k in ("class", "likely", "language", "encoder", "languages", "seed") if k in f}
        if "type" in f:
            r["type"] = f"T{types.setdefault(f['type'], len(types) + 1)}"
        err = (f.get("report") or {}).get("error") or {}
        if "path" in err:
            r["path"] = shape(err["path"])
        if "offset" in err:
            r["offset"] = err["offset"]
        out.append(r)
    return out


def markdown(schema_name, seed, findings, stats, redacted):
    lines = [f"# schema-fuzz: {schema_name}", "",
             f"Seed {seed}; {stats['values']} values, {stats['runs']} runs; "
             f"{stats['equal-except-encoding']} equal except encoding; {stats['left-out']} values left out "
             f"(no valid value from that seed); {stats.get('filled', 0)} values built with the generated types "
             f"({stats.get('not-expressible', 0)} they can't hold). **{len(findings)} finding(s).**", ""]
    by_class = {}
    for f in findings:
        by_class.setdefault(f["class"], []).append(f)
    for cls, fs in by_class.items():
        lines += [f"## {cls} ({len(fs)})", "", f"Likely: {LIKELY[cls]}.", ""]
        for f in fs[:50]:
            who = f.get("language") or ", ".join(f.get("languages", []))
            if f.get("encoder"):
                who = f"{f['encoder']} -> {who}"
            head = f"{f['type']}, seed {f['seed']}" if "type" in f and "seed" in f else f.get("type", "the schema")
            lines.append(f"### {head} ({who})" if who else f"### {head}")
            lines.append("")
            if redacted:
                for k in ("path", "offset"):
                    if k in f:
                        lines.append(f"- {k}: `{f[k]}`")
            else:
                if "message" in f:
                    lines += ["```", str(f["message"]).strip(), "```"]
                err = (f.get("report") or {}).get("error") or {}
                for k in ("path", "offset", "found", "expected", "attempts"):
                    if k in err:
                        lines.append(f"- {k}: `{err[k]}`")
                for k in ("value", "input", "output_value", "output"):
                    if k in f:
                        lines.append(f"- {k}: `{f[k]}`")
                if "shrunk" in f:
                    sh = f["shrunk"]
                    lines.append(f"- smallest value that fails the same way ({sh['bytes']} bytes): `{sh['value']}`")
                    lines.append(f"- its bytes: `{sh['input']}`")
                rp = f.get("replay")
                if isinstance(rp, dict):
                    for k, v in rp.items():
                        lines.append(f"- replay ({k}): `{v}`")
                elif rp:
                    lines.append(f"- replay: `{rp}`")
            lines.append("")
        if len(fs) > 50:
            lines += [f"... and {len(fs) - 50} more in report.json", ""]
    return "\n".join(lines) + "\n"


def write_reports(work, a, schema, seed, findings, stats):
    (work / "report.json").write_text(json.dumps({"schema": str(schema), "seed": seed, "stats": stats,
                                                  "findings": findings}, indent=2))
    (work / "report.md").write_text(markdown(schema.name, seed, findings, stats, False))
    if a.redact:
        red = redact(findings)
        (work / "report-redacted.json").write_text(json.dumps({"seed": seed, "stats": stats, "findings": red}, indent=2))
        (work / "report-redacted.md").write_text(markdown("(redacted)", seed, red, stats, True))
    counts = {}
    for f in findings:
        counts[f["class"]] = counts.get(f["class"], 0) + 1
    summary = ", ".join(f"{n} {c}" for c, n in sorted(counts.items())) or "no findings"
    print(f"schema-fuzz: {stats['values']} values, {stats.get('filled', 0)} built with the generated types, "
          f"{stats['runs']} runs: {summary}")
    print(f"  report: {work / 'report.md'}")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
