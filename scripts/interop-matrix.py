#!/usr/bin/env python3
"""The cross-language matrix (dgtlrift/cddlc#166): every language's reference
application decodes and re-encodes each test instance (scripts/instances.py),
then every other language decodes what each one wrote.

    scripts/interop-matrix.py INSTANCES [--langs cpp,python,...] [--work DIR]
        [--platform LABEL] [--export DIR] [--import DIR ...] [--dcbor] [-j N]

INSTANCES is an instances.json, or the directory it's in. Its schema is read
from the path it records (relative to the repository's root), and must have
the SHA-256 it records.

1. **Encode.** Each language decodes every valid instance and encodes it again
   (`refapp batch`). Its bytes should be the instance's, or the same value
   encoded otherwise (`equal-except-encoding`: integer or float width, length
   form, key order). The invalid instances must be rejected (`decode-error` or
   `constraint-violation`).
2. **Decode.** Every language decodes what every other language wrote, and
   encodes it again; the bytes should be the encoder's. A language's own
   bytes aren't decoded again by itself on the same platform: that's step 1.

Each (encoder, decoder, instance) has a verdict: `ok`, `equal-except-encoding`,
`different` (with the first path where the values differ), `decode-error`,
`crash`, or `skipped` (the type isn't one the decoder knows, or the encoder
wrote nothing). Encoders and decoders are named `<language>@<platform>`
(dgtlrift/cddlc#218); --platform defaults to this machine's, as
scripts/test-all.sh names it (`linux-x86_64`, `macos-arm64`, `windows-x86_64`).

--dcbor generates every library with `--dcbor` (deterministic encoding, RFC
8949 §4.2): then every language must write the same bytes for each instance,
and a decoder's bytes must be the encoder's exactly; `equal-except-encoding`
is a failure (`not-canonical`). Encodings made with and without it aren't
compared.

--export DIR writes each language's encodings to DIR/<language>@<platform>.json,
for another machine's --import DIR: its languages then decode them too, as
more rows of the matrix.

The report is DIR/matrix.json (every verdict that isn't `ok`, and the counts)
and DIR/matrix.md: rows are encoders, columns are decoders; a failing cell
counts its failures, and each is listed below with the type, the instance's
seed, the bytes and the decoder's error (path, offset, found, expected).

Exit: 0 when every verdict is `ok`, `equal-except-encoding` or `skipped`, and
every invalid instance is rejected; 1 otherwise; 2 on a usage error. Needs
cbor2 and each language's toolchain; a missing toolchain is reported and the
language left out, as refapp-matrix.py does.
"""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
import os
import platform as _platform
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.dont_write_bytecode = True


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


rm = load("refapp_matrix", "refapp-matrix.py")
fuzz = load("schema_fuzz", "schema-fuzz.py")

ACCEPTED = ("ok", "equal-except-encoding")
REJECTED = ("decode-error", "constraint-violation")


def platform_label():
    """This machine as scripts/test-all.sh names it: <os>-<arch>."""
    system = {"Linux": "linux", "Darwin": "macos", "Windows": "windows"}.get(_platform.system(),
                                                                          _platform.system().lower())
    if system.startswith(("mingw", "msys", "cygwin")):
        system = "windows"
    arch = _platform.machine().lower()
    arch = {"aarch64": "arm64", "amd64": "x86_64"}.get(arch, arch)
    return f"{system}-{arch}"


def load_instances(path):
    path = Path(path)
    if path.is_dir():
        path = path / "instances.json"
    if not path.is_file():
        raise SystemExit(f"interop-matrix: no instances at {path} (scripts/instances.py writes them)")
    inst = json.loads(path.read_text(encoding="utf-8"))
    if inst.get("format") != "cddlc-instances/1":
        raise SystemExit(f"interop-matrix: {path}: not a cddlc-instances/1 file")
    return inst


def schema_of(inst):
    schema = Path(inst["schema"])
    if not schema.is_absolute():
        schema = ROOT / schema
    if not schema.is_file():
        raise SystemExit(f"interop-matrix: the instances' schema isn't here: {schema}")
    if hashlib.sha256(schema.read_bytes()).hexdigest() != inst["sha256"]:
        raise SystemExit(f"interop-matrix: {schema} isn't the schema the instances were made from (SHA-256 differs)")
    return schema


def verdict(report, expected):
    """A decoder's verdict on bytes, against the bytes it should write back."""
    err = report.get("error") or {}
    if report.get("outcome") in REJECTED + ("crash",):
        v, detail = report["outcome"], err.get("message")
    else:
        v, detail = rm.classify(report, expected)
    return v, detail, {k: err[k] for k in ("path", "offset", "found", "expected", "message") if k in err}


def types_of(app):
    r = rm.run(app[0] + ["types"], env=app[1])
    return set(r.stdout.split()) if r.returncode == 0 else set()


def encode_stage(lang, app, known, inst, work):
    """One language through every instance: its encodings, its verdicts on the
    valid instances, and the invalid ones it took."""
    encodings, results, accepted = {}, [], []
    for kind, sets in inst["types"].items():
        if kind not in known:
            continue
        valid = [bytes.fromhex(v["cbor"]) for v in sets["valid"]]
        invalid = [bytes.fromhex(v["cbor"]) for v in sets["invalid"]]
        reps = fuzz.batch(app, kind, valid + invalid, work / f"{lang}.{kind}.encode.hex")
        out = []
        for i, data in enumerate(valid):
            rep = reps[i]
            v, detail, err = verdict(rep, data)
            seed = sets["valid"][i]["seed"]
            results.append({"type": kind, "seed": seed, "index": i, "verdict": v, "detail": detail, "error": err,
                            "input": data.hex()})
            out.append({"seed": seed, "cbor": rep.get("output") if v in ACCEPTED else None})
        encodings[kind] = out
        for j, data in enumerate(invalid):
            rep = reps[len(valid) + j]
            if rep.get("outcome") not in REJECTED:
                accepted.append({"type": kind, "seed": sets["invalid"][j]["seed"], "breaks": sets["invalid"][j]["breaks"],
                                 "input": data.hex(), "outcome": rep.get("outcome"),
                                 "error": (rep.get("error") or {}).get("message")})
    return encodings, results, accepted


def decode_stage(name, app, known, encoders, work):
    """One decoder through every other encoder's bytes, a batch per type."""
    results = []
    kinds = sorted({k for enc in encoders.values() for k in enc["types"]})
    for kind in kinds:
        items, where = [], []
        for ename, enc in encoders.items():
            if ename == name:
                continue
            for i, e in enumerate(enc["types"].get(kind, [])):
                if kind not in known or not e.get("cbor"):
                    results.append({"encoder": ename, "type": kind, "seed": e.get("seed"), "index": i,
                                    "verdict": "skipped",
                                    "detail": "the decoder doesn't know the type" if kind not in known
                                    else "the encoder wrote nothing"})
                    continue
                items.append(bytes.fromhex(e["cbor"]))
                where.append((ename, i, e.get("seed")))
        if not items:
            continue
        safe = "".join(c if c.isalnum() else "_" for c in name)
        reps = fuzz.batch(app, kind, items, work / f"{safe}.{kind}.decode.hex")
        for n, (ename, i, seed) in enumerate(where):
            v, detail, err = verdict(reps[n], items[n])
            results.append({"encoder": ename, "type": kind, "seed": seed, "index": i, "verdict": v,
                            "detail": detail, "error": err, "input": items[n].hex()})
    return results


def markdown(inst, plat, names, cells, encode, negatives, failures, note):
    lines = [f"# Interop matrix: {Path(inst['schema']).name}", "",
             f"Instances: seeds {inst['seed']}..{inst['seed'] + inst['count'] - 1}, from cddlc {inst['cddlc']}; "
             f"schema SHA-256 {inst['sha256'][:12]}. This run: {plat}.", ""]
    if note:
        lines += [note, ""]

    def cell(c):
        if not c:
            return "–"
        bad = sum(n for k, n in c.items() if k not in ACCEPTED + ("skipped",))
        ok = sum(c.get(k, 0) for k in ACCEPTED)
        if not bad and not ok:
            return f"skipped {c.get('skipped', 0)}"
        s = f"**{bad} FAIL**" if bad else f"ok {ok}"
        if c.get("equal-except-encoding"):
            s += f" (≈{c['equal-except-encoding']})"
        return s

    decoders = [n for n in names if n.endswith("@" + plat)]
    lines.append("| encoder ↓ decoder → | " + " | ".join(decoders) + " |")
    lines.append("|---|" + "---|" * len(decoders))
    lines.append("| **the instances** | " + " | ".join(cell(encode.get(d)) for d in decoders) + " |")
    for e in names:
        lines.append(f"| {e} | " + " | ".join("" if e == d else cell(cells.get(e, {}).get(d)) for d in decoders) + " |")
    lines.append("| **rejects the invalid** | " + " | ".join(
        (f"**{len(negatives[d]['accepted'])} taken**" if negatives[d]["accepted"] else f"ok {negatives[d]['rejected']}")
        if d in negatives else "–" for d in decoders) + " |")
    lines += ["", "≈: the same value, encoded otherwise (integer or float width, length form, key order).", ""]
    if failures:
        lines += [f"## Failures ({len(failures)})", ""]
        for f in failures[:200]:
            err = f.get("error") or {}
            where = ", ".join(f"{k} {json.dumps(err[k], ensure_ascii=False)}" for k in ("path", "offset", "found", "expected") if k in err)
            lines.append(f"- {f['encoder']} → {f['decoder']}: `{f['type']}` seed {f['seed']}: **{f['verdict']}**"
                         + (f": {f['detail']}" if f.get("detail") else "") + (f"; {where}" if where else ""))
            lines.append(f"  bytes `{f.get('input', '')[:200]}`")
        if len(failures) > 200:
            lines.append(f"- … and {len(failures) - 200} more, in matrix.json")
    return "\n".join(lines) + "\n"


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("instances")
    p.add_argument("--langs", default="cpp,csharp,python,php,go,java,java-ee,nodejs,rust,c,lua,dart,swift")
    p.add_argument("--work", type=Path)
    p.add_argument("--platform", default=None, help="this machine's label (default: <os>-<arch>)")
    p.add_argument("--export", type=Path, help="write each language's encodings here")
    p.add_argument("--import", dest="imports", type=Path, action="append", default=[],
                   help="decode the encodings another machine exported here, too (repeatable)")
    p.add_argument("--dcbor", action="store_true", help="deterministic encoding: the same bytes from every language")
    p.add_argument("-j", "--jobs", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    p.add_argument("--cddlc", default=str(ROOT / "target" / "debug" / ("cddlc.exe" if os.name == "nt" else "cddlc")))
    p.add_argument("--python", default=os.environ.get("CDDLC_PYTHON", sys.executable))
    if len(sys.argv) == 1:
        p.print_help()
        return 2
    a = p.parse_args()
    rm.ensure_cbor2(sys.argv, a.python)
    fuzz.cbor2 = rm.cbor2
    inst = load_instances(a.instances)
    schema = schema_of(inst)
    plat = a.platform or platform_label()
    langs = rm.ensure_tools(a.cddlc, [l for l in a.langs.split(",") if l], a.python)
    if not langs:
        print("interop-matrix: no language to run", file=sys.stderr)
        return 2
    work = a.work or Path(tempfile.mkdtemp(prefix="interop-matrix-"))
    work.mkdir(parents=True, exist_ok=True)

    # Build every language's app, in parallel; one that doesn't build is a failure.
    build_failures = {}

    def build(lang):
        try:
            return lang, rm.build(lang, schema, work, a.cddlc, a.python, extra=["--dcbor"] if a.dcbor else [])
        except SystemExit as e:
            build_failures[lang] = str(e)[-2000:]
            return lang, None

    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        apps = {l: app for l, app in pool.map(build, langs) if app}
    known = {l: types_of(app) for l, app in apps.items()}

    # 1. Encode, every language at once.
    encoders, encode_cells, negatives, failures = {}, {}, {}, []

    def enc(lang):
        return lang, encode_stage(lang, apps[lang], known[lang], inst, work)

    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        for lang, (encodings, results, accepted) in pool.map(enc, list(apps)):
            name = f"{lang}@{plat}"
            encoders[name] = {"format": "cddlc-encodings/1", "language": lang, "platform": plat,
                              "schema": inst["schema"], "sha256": inst["sha256"], "seed": inst["seed"],
                              "count": inst["count"], "dcbor": a.dcbor, "types": encodings}
            c = {}
            for r in results:
                c[r["verdict"]] = c.get(r["verdict"], 0) + 1
                if r["verdict"] not in ACCEPTED:
                    failures.append(dict(r, encoder="the instances", decoder=name))
            encode_cells[name] = c
            negatives[name] = {"rejected": sum(len(s["invalid"]) for k, s in inst["types"].items() if k in known[lang])
                               - len(accepted), "accepted": accepted}
            for x in accepted:
                failures.append(dict(x, encoder="the invalid instances", decoder=name, verdict="accepted",
                                     detail=f"broken: {x['breaks']}; outcome {x['outcome']}"))
    if a.export:
        a.export.mkdir(parents=True, exist_ok=True)
        for name, e in encoders.items():
            (a.export / f"{name}.json").write_text(json.dumps(e, indent=1) + "\n", encoding="utf-8")

    # Other machines' encodings: the same instances, or they aren't comparable.
    note = ""
    for d in a.imports:
        for f in sorted(Path(d).glob("*@*.json")):
            e = json.loads(f.read_text(encoding="utf-8"))
            if e.get("format") != "cddlc-encodings/1":
                continue
            name = f"{e['language']}@{e['platform']}"
            if (e["sha256"], e["seed"], e["count"]) != (inst["sha256"], inst["seed"], inst["count"]):
                note += f"Not compared: {f} is of other instances (schema or seeds differ).\n"
                continue
            if bool(e.get("dcbor")) != a.dcbor:
                note += f"Not compared: {f} was made {'without' if a.dcbor else 'with'} --dcbor.\n"
                continue
            if name in encoders:
                note += f"Not compared: {f}: {name} is this machine's own.\n"
                continue
            encoders[name] = e

    # Deterministic encoding: every language's bytes for an instance the same.
    if a.dcbor:
        for kind, sets in inst["types"].items():
            for i, v in enumerate(sets["valid"]):
                wrote = {n: e["types"][kind][i]["cbor"] for n, e in encoders.items()
                         if kind in e["types"] and i < len(e["types"][kind]) and e["types"][kind][i].get("cbor")}
                if len(set(wrote.values())) > 1:
                    groups = {}
                    for n, h in wrote.items():
                        groups.setdefault(h, []).append(n)
                    failures.append({"encoder": ", ".join(sorted(wrote)), "decoder": "-", "type": kind,
                                     "seed": v["seed"], "verdict": "not-canonical",
                                     "detail": "the languages wrote different bytes: "
                                     + "; ".join(f"{', '.join(sorted(ns))}: {h[:40]}" for h, ns in groups.items()),
                                     "input": v["cbor"]})

    # 2. Decode: every decoder here, every encoder (here and imported).
    cells = {}

    def dec(lang):
        name = f"{lang}@{plat}"
        return name, decode_stage(name, apps[lang], known[lang], encoders, work)

    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        for dname, results in pool.map(dec, list(apps)):
            for r in results:
                if a.dcbor and r["verdict"] == "equal-except-encoding":
                    r["verdict"] = "not-canonical"
                c = cells.setdefault(r["encoder"], {}).setdefault(dname, {})
                c[r["verdict"]] = c.get(r["verdict"], 0) + 1
                if r["verdict"] not in ACCEPTED + ("skipped",):
                    failures.append(dict(r, decoder=dname))

    for lang, msg in build_failures.items():
        failures.append({"encoder": "-", "decoder": f"{lang}@{plat}", "type": "-", "seed": None,
                         "verdict": "build", "detail": msg.splitlines()[0] if msg else "", "error": {"message": msg}})
    names = sorted(encoders, key=lambda n: (not n.endswith("@" + plat), n))
    report = {"format": "cddlc-interop-matrix/1", "platform": plat, "dcbor": a.dcbor, "schema": inst["schema"],
              "sha256": inst["sha256"], "seed": inst["seed"], "count": inst["count"],
              "encoders": names, "decoders": [f"{l}@{plat}" for l in apps], "build_failures": build_failures,
              "encode": encode_cells, "cells": cells, "negatives": negatives, "failures": failures}
    (work / "matrix.json").write_text(json.dumps(report, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    (work / "matrix.md").write_text(markdown(inst, plat, names, cells, encode_cells, negatives, failures, note.strip()),
                                    encoding="utf-8")
    total = sum(n for c in list(encode_cells.values()) + [x for e in cells.values() for x in e.values()]
                for k, n in c.items() if k in ACCEPTED)
    print(f"interop matrix: {Path(inst['schema']).name} on {plat}: {len(apps)} decoders, {len(names)} encoders, "
          f"{total} ok, {len(failures)} failures: {work / 'matrix.md'}")
    for f in failures[:20]:
        print(f"  {f['encoder']} -> {f['decoder']}: {f['type']} seed {f['seed']}: {f['verdict']}"
              + (f": {f['detail']}" if f.get("detail") else ""))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
