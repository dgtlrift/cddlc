#!/usr/bin/env python3
"""Checks that the reference applications agree on why bytes don't decode
(dgtlrift/cddlc#164): for each type of a schema, valid values from `cddlc
sample`, each broken a few ways (a value of the wrong type, a member left out,
an unknown member added), go to every application, whose reports must give the
same outcome (`decode-error` or `constraint-violation`), error path, byte
offset and item found.

With --values, each leaf is also given other values of its own type (0 and a
large number, empty and long text or bytes). Those `cddlc validate` rejects
break a constraint, and every application must reject them, with the same
outcome, path, offset and item found (dgtlrift/cddlc#342, #356).

    scripts/decode-errors.py SCHEMA.cddl [--langs python,go,cpp,csharp,php,nodejs] [--seeds 3] [--values] [--work DIR]

Prints one line per disagreement and a summary; exits 1 when there are any.
`expected` and the message are each language's own words, and aren't compared.
"""
import argparse
import importlib.util
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


matrix = load("refapp_matrix", "refapp-matrix.py")
fuzz = load("schema_fuzz", "schema-fuzz.py")

# A value of another type for each kind of leaf.
WRONG = {
    "uint": ("text", "x"),
    "nint": ("text", "x"),
    "text": ("uint", 7),
    "bytes": ("text", "x"),
    "raw": ("text", "x"),
    "array": ("uint", 7),
    "map": ("uint", 7),
}


def breakages(node, path=()):
    """(description, broken tree) for each way to break `node`: each leaf or
    container given a value of another type, each map member left out, and an
    unknown member added to each map."""
    kind = node[0]
    yield f"{'/'.join(map(str, path)) or '$'}: {WRONG.get(kind, ('?',))[0]} for {kind}", WRONG.get(kind, ("uint", 7))
    if kind == "array":
        for i, n in enumerate(node[1]):
            for d, b in breakages(n, path + (i,)):
                yield d, ("array", node[1][:i] + [b] + node[1][i + 1:])
    elif kind == "map":
        entries = node[1]
        for i, (k, v) in enumerate(entries):
            yield f"{'/'.join(map(str, path + (k[1],)))}: left out", ("map", entries[:i] + entries[i + 1:])
            for d, b in breakages(v, path + (k[1],)):
                yield d, ("map", entries[:i] + [(k, b)] + entries[i + 1:])
        yield f"{'/'.join(map(str, path)) or '$'}: unknown member", ("map", entries + [(("text", "zz-unknown"), ("uint", 1))])
    elif kind == "tag":
        for d, b in breakages(node[2], path):
            yield d, ("tag", node[1], b)


# Other values of a leaf's own type, for --values.
OTHER_VALUES = {
    "uint": [("uint", 0), ("uint", 10**12)],
    "nint": [("nint", 0), ("nint", 10**12)],
    "text": [("text", ""), ("text", "x" * 70)],
    "bytes": [("bytes", b""), ("bytes", b"\xff" * 70)],
}


def value_breakages(node, path=()):
    """(description, tree) for each leaf of `node` given another value of its type."""
    kind = node[0]
    for other in OTHER_VALUES.get(kind, ()):
        if other != node:
            yield f"{'/'.join(map(str, path)) or '$'}: {other[0]} {str(other[1])[:12]}", other
    if kind == "array":
        for i, n in enumerate(node[1]):
            for d, b in value_breakages(n, path + (i,)):
                yield d, ("array", node[1][:i] + [b] + node[1][i + 1:])
    elif kind == "map":
        entries = node[1]
        for i, (k, v) in enumerate(entries):
            for d, b in value_breakages(v, path + (k[1],)):
                yield d, ("map", entries[:i] + [(k, b)] + entries[i + 1:])
    elif kind == "tag":
        for d, b in value_breakages(node[2], path):
            yield d, ("tag", node[1], b)


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("schema", type=Path)
    p.add_argument("--langs", default="python,go,cpp,csharp,php,nodejs,java,java-ee,rust,c,lua,dart,swift")
    p.add_argument("--seeds", type=int, default=3)
    p.add_argument("--values", action="store_true", help="also break leaves' values within their type")
    p.add_argument("--work", type=Path)
    p.add_argument("--cddlc", default=str(HERE.parent / "target" / "debug" / "cddlc"))
    p.add_argument("--python", default=sys.executable)
    a = p.parse_args()
    langs = a.langs.split(",")
    work = a.work or Path(tempfile.mkdtemp(prefix="decode-errors-"))
    apps = {l: matrix.build(l, a.schema.resolve(), work, a.cddlc, a.python) for l in langs}
    kinds = subprocess.run(apps[langs[0]][0] + ["types"], capture_output=True, text=True, errors="replace",
                           env=apps[langs[0]][1]).stdout.split()
    checked = agree = by_values = all_take = 0
    problems = []
    for kind in kinds:
        seen = set()
        for seed in range(1, a.seeds + 1):
            r = subprocess.run([a.cddlc, "sample", "--cddl", str(a.schema), "--type", kind, "--format", "cbor",
                                "--seed", str(seed)], capture_output=True)
            if r.returncode or not r.stdout:
                continue
            tree, _ = fuzz.parse(r.stdout)
            cases = [(d, b, False) for d, b in breakages(tree)]
            if a.values:
                cases += [(d, b, True) for d, b in value_breakages(tree)]
            for desc, broken, by_value in cases:
                data = fuzz.serialize(broken)
                if data in seen:
                    continue
                seen.add(data)
                # A value of the right type is broken only if cddlc says so.
                if by_value and fuzz.validates(a.cddlc, a.schema, [], kind, data, work)[0]:
                    continue
                path = work / "in.cbor"
                path.write_bytes(data)
                reports = {l: matrix.decode(apps[l], kind, path, work / f"{l}.out") for l in langs}
                errs = {l: rep.get("error") or {} for l, rep in reports.items()}
                outcomes = {l: rep.get("outcome") for l, rep in reports.items()}
                rejected = {l: o in ("decode-error", "constraint-violation") for l, o in outcomes.items()}
                # Bytes cddlc rejects that some applications take and others
                # don't. When every one takes them (a constraint none checks,
                # such as .abnf), they agree.
                if by_value and not all(rejected.values()):
                    if any(rejected.values()):
                        checked += 1
                        by_values += 1
                        problems.append((kind, desc, data.hex(), {l: {"outcome": outcomes[l]} for l in langs}))
                    else:
                        all_take += 1
                    continue
                # Only where every application rejects the bytes: whether a
                # broken value is still valid is the matrix's business.
                if not all(o in ("decode-error", "constraint-violation") for o in outcomes.values()):
                    continue
                checked += 1
                by_values += by_value
                # The outcome too: a control broken is a constraint violation
                # in every language (dgtlrift/cddlc#356).
                errs = {l: dict(e, outcome=outcomes[l]) for l, e in errs.items()}
                diffs = [k for k in ("outcome", "path", "offset", "found")
                         if len({json.dumps(e.get(k)) for e in errs.values()}) > 1]
                if diffs:
                    problems.append((kind, desc, data.hex(), {l: {k: errs[l].get(k) for k in diffs} for l in langs}))
                else:
                    agree += 1
    for kind, desc, hx, d in problems:
        print(f"{kind} ({desc}): {hx}\n  " + "\n  ".join(f"{l}: {json.dumps(v)}" for l, v in d.items()))
    print(f"decode-errors: {a.schema.name}, {', '.join(langs)}: {checked} broken values, "
          f"{agree} agree, {len(problems)} disagree" + (f" ({by_values} broken by value, {all_take} more that every application takes)" if a.values else ""))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
