#!/usr/bin/env python3
"""Test instances that exercise a schema (dgtlrift/cddlc#165): a stored,
seeded set of values for each of its types, valid and invalid, that any
language's reference application can decode, on any machine.

    scripts/instances.py SCHEMA.cddl --out DIR [--types T1,T2] [--seed N]
        [--count N] [--negatives N] [--include-dir DIR] [-j N]

For each type (each rule `cddlc sample` can give a value of):

- valid instances: the minimal value (`cddlc sample --minimal`), then one from
  each seed N .. N+count-1 (`cddlc sample --seed`: any alternative of a
  choice, optional members there or not, repeat counts past the minimum,
  numbers and text at their edges). The same value from two seeds is kept once.
- invalid instances: valid ones broken one way each (a leaf or container given
  an item of another type, a map member left out, an unknown member added;
  scripts/decode-errors.py's breakages), kept only when `cddlc validate`
  rejects them. Every decoder must reject them too.

DIR/instances.json holds them all, with the schema's path, SHA-256 and size,
the cddlc that made them and the seeds, so a failure can be replayed:

    {"format": "cddlc-instances/1", "schema": ..., "sha256": ..., "bytes": ...,
     "cddlc": "v1.4.1", "seed": 1, "count": 10,
     "types": {"T": {"valid":   [{"seed": 3, "cbor": "<hex>", "diag": "...", "json": ...}],
                     "invalid": [{"seed": 3, "breaks": "$/name: uint for text", "cbor": "<hex>"}]}},
     "skipped": {"group-rule": "no sample: ..."}}

`seed` is null for the minimal value. `diag` is CBOR diagnostic notation,
exact; `json` is `cddlc sample --format json`'s description, null where JSON
can't hold the value, and lossy where it can (tags are dropped, bytes are
base64url text): the CBOR is what's compared.

Exit: 0 when written, 2 on a usage error. Needs a built cddlc and cbor2
(as the other interop scripts do).
"""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
import os
import re
import subprocess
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
errors = load("decode_errors", "decode-errors.py")

RULE = re.compile(r"^([A-Za-z@_$][A-Za-z0-9@_$.\-]*)\s*(/{0,2}=)")


def run(cmd):
    return subprocess.run(cmd, capture_output=True)


def rule_names(cddlc, schema, includes):
    """The schema's rules, as `cddlc flatten` prints them, in order; generic
    ones (`name<T> = ...`) left out: they have no value of their own."""
    r = run([cddlc, "flatten", str(schema)] + includes)
    if r.returncode:
        raise SystemExit(f"instances: cddlc flatten failed\n{r.stderr.decode(errors='replace')}")
    names = []
    for line in r.stdout.decode().splitlines():
        m = RULE.match(line)
        if m and m.group(1) not in names:
            names.append(m.group(1))
    return names


def sample(cddlc, schema, includes, kind, fmt, extra):
    r = run([cddlc, "sample", "--cddl", str(schema), "--type", kind, "--format", fmt] + extra + includes)
    return (r.stdout if r.returncode == 0 else None), r.stderr.decode(errors="replace").strip()


def version(cddlc):
    r = run([cddlc, "--version"])
    words = r.stdout.decode().split() if r.returncode == 0 else []
    return next((w for w in words if w.startswith("v")), "unknown")


def instances_of(a, schema, includes, kind, work):
    """(valid, invalid, why none) for one type."""
    valid, seen, why = [], set(), ""
    for seed in [None] + list(range(a.seed, a.seed + a.count)):
        extra = ["--minimal"] if seed is None else ["--seed", str(seed)]
        data, err = sample(a.cddlc, schema, includes, kind, "cbor", extra)
        if not data:
            why = why or err
            continue
        if data in seen:
            continue
        seen.add(data)
        diag, _ = sample(a.cddlc, schema, includes, kind, "diag", extra)
        text, _ = sample(a.cddlc, schema, includes, kind, "json", extra)
        try:
            desc = json.loads(text) if text else None
        except json.JSONDecodeError:
            desc = None
        valid.append({"seed": seed, "cbor": data.hex(),
                      "diag": diag.decode(errors="replace").strip() if diag else None, "json": desc})
    # At most two from each valid instance, so they come from several.
    invalid, broken_seen = [], set(seen)
    for inst in valid:
        if len(invalid) >= a.negatives:
            break
        mine = 0
        try:
            tree, _ = fuzz.parse(bytes.fromhex(inst["cbor"]))
        except Exception:
            continue
        for desc, broken in errors.breakages(tree):
            if len(invalid) >= a.negatives or mine >= 2:
                break
            data = fuzz.serialize(broken)
            if data in broken_seen:
                continue
            broken_seen.add(data)
            ok, _ = fuzz.validates(a.cddlc, schema, includes, kind, data, work)
            if not ok:
                invalid.append({"seed": inst["seed"], "breaks": desc, "cbor": data.hex()})
                mine += 1
    return valid, invalid, why


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("schema", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--types", default="", help="only these types (comma-separated)")
    p.add_argument("--seed", type=int, default=1, help="first seed (default 1)")
    p.add_argument("--count", type=int, default=10, help="seeded values per type (default 10)")
    p.add_argument("--negatives", type=int, default=5, help="invalid instances per type, at most (default 5)")
    p.add_argument("--include-dir", type=Path, action="append", default=[])
    p.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 2, help="types at once (default: the CPUs)")
    p.add_argument("--cddlc", default=str(ROOT / "target" / "debug" / ("cddlc.exe" if os.name == "nt" else "cddlc")))
    p.add_argument("--python", default=os.environ.get("CDDLC_PYTHON", sys.executable))
    if len(sys.argv) == 1:
        p.print_help()
        return 2
    a = p.parse_args()
    rm.ensure_cbor2(sys.argv, a.python)
    fuzz.cbor2 = rm.cbor2
    if not Path(a.cddlc).is_file():
        print(f"instances: no cddlc at {a.cddlc}: build it with `cargo build`, or pass --cddlc PATH", file=sys.stderr)
        return 2
    schema = a.schema
    if not schema.is_file():
        print(f"instances: no schema at {schema}", file=sys.stderr)
        return 2
    includes = [x for d in a.include_dir for x in ("--include-dir", str(d))]
    wanted = [t for t in a.types.split(",") if t]
    kinds = wanted or rule_names(a.cddlc, schema, includes)
    work = Path(tempfile.mkdtemp(prefix="instances-"))
    data = schema.read_bytes()

    # The types in parallel, each in its own folder (`cddlc validate` reads a
    # file); the results in the schema's order.
    def one(i_kind):
        i, kind = i_kind
        folder = work / str(i)
        folder.mkdir()
        return instances_of(a, schema, includes, kind, folder)

    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
        results = list(pool.map(one, enumerate(kinds)))
    # The path as given, with `/`: the same on every platform from the same place.
    out = {"format": "cddlc-instances/1", "schema": schema.as_posix(),
           "sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data),
           "cddlc": version(a.cddlc), "seed": a.seed, "count": a.count, "types": {}, "skipped": {}}
    nv = ni = 0
    for kind, (valid, invalid, why) in zip(kinds, results):
        if not valid:
            out["skipped"][kind] = f"no sample: {why.splitlines()[-1] if why else 'none'}"
            continue
        out["types"][kind] = {"valid": valid, "invalid": invalid}
        nv += len(valid)
        ni += len(invalid)
    a.out.mkdir(parents=True, exist_ok=True)
    (a.out / "instances.json").write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"instances: {schema.name}: {len(out['types'])} types, {nv} valid, {ni} invalid"
          + (f", {len(out['skipped'])} skipped" if out["skipped"] else "") + f": {a.out / 'instances.json'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
