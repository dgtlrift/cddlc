#!/usr/bin/env python3
"""Interop matrix of the reference applications (dgtlrift/cddlc#163, #164).

    scripts/refapp-matrix.py SCHEMA.cddl [--langs cpp,csharp,python] [--work DIR]

For each language: generates the library and its reference application
(`cddlc generate --interop`), and builds the application. Then, for each type
every application knows that `cddlc sample` can give a value of:

  1. each application decodes the sample and encodes it again;
  2. each application's bytes are decoded by every other application.

A result is `ok` when the bytes come back the same. Otherwise the decoded
values are compared: `equal-except-encoding` (the same value, encoded
differently: integer or float width, length form, key order) or `different`,
with the first path where they differ. A decode error or crash is reported
with the application's message.

Writes DIR/matrix.json and prints a summary. Exits 0 when every result is
`ok` or `equal-except-encoding`, 1 otherwise, 2 on a usage or build error.
Needs cbor2 (the Python backend's runtime) to compare values.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import cbor2

ROOT = Path(__file__).resolve().parent.parent

# Every tag as a plain CBORTag: cbor2 turns some into its own objects (tag 1
# into a datetime), which fails for an epoch no datetime holds, and drops
# 55799. The comparison is of the data, not of what cbor2 makes of it.
_RAW_TAGS = {t: (lambda tag: lambda value, _immutable: cbor2.CBORTag(tag, value))(t)
             for t in list(range(0, 1100)) + [55799]}


def loads(data):
    return cbor2.loads(data, semantic_decoders=_RAW_TAGS)


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def build(lang, schema, work, cddlc, python, include_dirs=()):
    """Generates and builds one language's application; returns how to run it."""
    out = work / lang
    includes = [a for d in include_dirs for a in ("--include-dir", str(d))]
    r = run([cddlc, "generate", str(schema), "-l", lang, "--interop", "--interop-langs", lang, "-o", str(out)] + includes)
    if r.returncode:
        raise SystemExit(f"{lang}: generate failed\n{r.stderr}")
    name = schema.stem
    pkg = next(out.glob(f"{name}-cbor*"))
    app = out / f"{name}-interop" / lang
    if lang == "python":
        env = dict(os.environ, PYTHONPATH=str(pkg / "src"))
        return [python, str(app / "refapp.py")], env
    if lang == "cpp":
        shutil.copy(app / "refapp.cpp", pkg / "test" / "refapp.cpp")
        cmake = (pkg / "CMakeLists.txt").read_text()
        lib = next(l.split()[1].rstrip(")") for l in cmake.splitlines() if l.startswith("target_link_libraries(test_roundtrip"))
        (pkg / "CMakeLists.txt").write_text(cmake + f"\nadd_executable(refapp test/refapp.cpp)\ntarget_link_libraries(refapp {lib})\n")
        for step in (["cmake", "-S", str(pkg), "-B", str(pkg / "build")], ["cmake", "--build", str(pkg / "build"), "--target", "refapp"]):
            r = run(step)
            if r.returncode:
                raise SystemExit(f"cpp: {' '.join(step)} failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return [str(pkg / "build" / "refapp")], None
    if lang == "csharp":
        shutil.copytree(app / "refapp", pkg / "refapp", dirs_exist_ok=True)
        r = run(["dotnet", "build", str(pkg / "refapp"), "-c", "Release", "--nologo", "-v", "q", "-o", str(pkg / "refapp" / "out")])
        if r.returncode:
            raise SystemExit(f"csharp: build failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return ["dotnet", str(pkg / "refapp" / "out" / "refapp.dll")], None
    raise SystemExit(f"no reference application for {lang}")


def decode(app, kind, path, out):
    """One application's report on decoding `path`, its bytes written to `out`."""
    cmd, env = app
    r = run(cmd + ["decode", "--type", kind, "--in", str(path), "--out", str(out)], env=env)
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except (json.JSONDecodeError, IndexError):
        return {"outcome": "crash", "error": {"message": (r.stderr or r.stdout)[-500:]}}


def first_difference(a, b, path="$"):
    """The first path where two decoded values differ, or None."""
    if isinstance(a, cbor2.CBORTag) and isinstance(b, cbor2.CBORTag):
        if a.tag != b.tag:
            return f"{path} (tag {a.tag} vs {b.tag})"
        return first_difference(a.value, b.value, f"{path}<{a.tag}>")
    if isinstance(a, dict) and isinstance(b, dict):
        for k in a:
            if k not in b:
                return f"{path}.{k} (missing)"
            d = first_difference(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        extra = [k for k in b if k not in a]
        return f"{path}.{extra[0]} (extra)" if extra else None
    if isinstance(a, list) and isinstance(b, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_difference(x, y, f"{path}[{i}]")
            if d:
                return d
        return None if len(a) == len(b) else f"{path} (length {len(a)} vs {len(b)})"
    return None if a == b and type(a) is type(b) else f"{path} ({a!r} vs {b!r})"


def classify(report, expected):
    """`ok`, `equal-except-encoding`, `different` or the report's error."""
    outcome = report.get("outcome")
    if outcome in ("decode-error", "crash"):
        return outcome, report.get("error", {}).get("message")
    out = bytes.fromhex(report.get("output", ""))
    if out == expected:
        return "ok", None
    try:
        d = first_difference(loads(expected), loads(out))
    except Exception as e:
        return "different", f"undecodable output: {e}"
    return ("equal-except-encoding", None) if d is None else ("different", d)


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("schema", type=Path)
    p.add_argument("--langs", default="cpp,csharp,python")
    p.add_argument("--work", type=Path)
    p.add_argument("--cddlc", default=str(ROOT / "target" / "debug" / "cddlc"))
    p.add_argument("--python", default=os.environ.get("CDDLC_PYTHON", sys.executable))
    a = p.parse_args()
    work = a.work or Path(tempfile.mkdtemp(prefix="refapp-matrix-"))
    langs = [l for l in a.langs.split(",") if l]
    apps = {l: build(l, a.schema.resolve(), work, a.cddlc, a.python) for l in langs}

    known = None
    for app in apps.values():
        r = run(app[0] + ["types"], env=app[1])
        names = set(r.stdout.split())
        known = names if known is None else known & names
    (work / "samples").mkdir(exist_ok=True)
    results = []
    for kind in sorted(known):
        sample = work / "samples" / f"{kind}.cbor"
        if run([a.cddlc, "sample", "--cddl", str(a.schema), "--type", kind, "--format", "cbor", "-o", str(sample)]).returncode:
            continue  # not a rule of its own (`<rule>-alt0`), or no sample
        expected = sample.read_bytes()
        outs = {}
        for lang, app in apps.items():
            out = work / lang / f"{kind}.out.cbor"
            rep = decode(app, kind, sample, out)
            verdict, detail = classify(rep, expected)
            results.append({"type": kind, "encoder": "cddlc sample", "decoder": lang, "result": verdict, "detail": detail})
            if out.exists() and verdict in ("ok", "equal-except-encoding"):
                outs[lang] = out
        for src, out in outs.items():
            for lang, app in apps.items():
                if lang == src:
                    continue
                rep = decode(app, kind, out, work / lang / f"{kind}.from-{src}.cbor")
                verdict, detail = classify(rep, out.read_bytes())
                results.append({"type": kind, "encoder": src, "decoder": lang, "result": verdict, "detail": detail})

    (work / "matrix.json").write_text(json.dumps(results, indent=2))
    bad = [r for r in results if r["result"] not in ("ok", "equal-except-encoding")]
    counts = {}
    for r in results:
        counts[r["result"]] = counts.get(r["result"], 0) + 1
    print(f"refapp matrix: {a.schema.name}, {', '.join(langs)}: " + ", ".join(f"{n} {k}" for k, n in sorted(counts.items())))
    for r in bad:
        print(f"  {r['type']}: {r['encoder']} -> {r['decoder']}: {r['result']}: {r['detail']}")
    print(f"  details: {work / 'matrix.json'}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
