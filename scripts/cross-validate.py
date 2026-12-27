#!/usr/bin/env python3
"""Check cddlc's test instances with CDDL tools that aren't cddlc
(dgtlrift/cddlc#162, #167): every valid instance should be accepted and
every invalid one rejected, by cddlc and by each tool. Where they disagree,
either cddlc or the tool is wrong, and the report says which instance.

    scripts/cross-validate.py INSTANCES.json ... [--tools LIST] [--json OUT]
        [-j N] [--timeout S] [--generate N]

INSTANCES.json is what scripts/instances.py writes. Tools (`--tools`, comma-
separated; default: every one found):

- cddlc: `cddlc validate` (target/debug/cddlc, or $CDDLC)
- anweiss: anweiss/cddl's `cddl validate` ($CDDL_RS, or `cddl` on PATH)
- cabo: the RFC 8610 author's Ruby gem, `cddl SPEC validate` ($CDDL_RB only:
  the gem's command is called `cddl` too, like anweiss/cddl's)
- zcbor: NordicSemiconductor's `zcbor validate` ($ZCBOR, or `zcbor`)

anweiss/cddl and the gem validate against a schema's first rule: each type is
checked with a copy of the schema (flattened by `cddlc flatten`) that starts
with `cddlc-check-root = TYPE`. anweiss/cddl exits 0 when validation fails,
so its verdict is read from what it prints.

--generate N: the other way round, too. The gem makes N values of each type
(`cddl SPEC generate N`, in diagnostic notation), and `cddlc validate --edn`
must accept every one: a value cddlc rejects is a disagreement of kind
`generated`. It needs a cddlc with `validate --edn` (#114).

CBOR only: the instances' JSON is a lossy description (tags dropped, bytes as
base64url text).

Prints one line per schema and tool, then each disagreement; with --json,
writes them all as JSON. Exit: 0 when every tool that ran agrees with the
instances, 1 otherwise, 2 on a usage error.
"""
import argparse
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def find(env, *names):
    if os.environ.get(env):
        return os.environ[env]
    for n in names:
        p = shutil.which(n)
        if p:
            return p
    return None


class Tool:
    """One validator: `check(schema, type, cbor_path)` gives True (accepted),
    False (rejected) or a string (it couldn't say: the schema didn't load,
    it crashed, it timed out)."""

    name = ""

    def __init__(self, exe, timeout):
        self.exe = exe
        self.timeout = timeout

    def run(self, args):
        try:
            p = subprocess.run(
                args, capture_output=True, text=True, timeout=self.timeout, errors="replace"
            )
        except subprocess.TimeoutExpired:
            return None, f"timed out after {self.timeout}s"
        return p, None


class Cddlc(Tool):
    name = "cddlc"

    def check(self, schema, ty, cbor, rooted):
        p, err = self.run([self.exe, "validate", "--cddl", schema, "--type", ty, "--cbor", cbor])
        if err:
            return err
        if ": OK (" in p.stdout:
            return True
        if ": FAIL (" in p.stdout or "decode error" in p.stderr:
            return False
        return "error: " + (p.stderr.strip().splitlines() or ["no output"])[-1]


class Anweiss(Tool):
    name = "anweiss"

    def check(self, schema, ty, cbor, rooted):
        p, err = self.run([self.exe, "validate", "--cddl", rooted, "--cbor", cbor])
        if err:
            return err
        out = p.stdout + p.stderr
        if "is successful" in out:
            return True
        if "failed:" in out and "Validation of" in out:
            return False
        return "error: " + (out.strip().splitlines() or ["no output"])[-1][:200]


class Cabo(Tool):
    name = "cabo"

    def check(self, schema, ty, cbor, rooted):
        p, err = self.run([self.exe, rooted, "validate", cbor])
        if err:
            return err
        if p.returncode == 0:
            return True
        out = p.stdout + p.stderr
        # A schema the gem can't load: a Ruby backtrace or a parse error.
        if "Error" in out and ("from " in out or "Parse" in out or "undefined" in out):
            return "error: " + (out.strip().splitlines() or ["no output"])[0][:200]
        return False


class Zcbor(Tool):
    name = "zcbor"

    def check(self, schema, ty, cbor, rooted):
        p, err = self.run(
            [self.exe, "validate", "-c", rooted, "-t", "cddlc-check-root", "-i", cbor,
             "--input-as", "cbor", "--default-max-qty", "64"]
        )
        if err:
            return err
        if p.returncode == 0:
            return True
        out = p.stdout + p.stderr
        if "Traceback" in out and "CddlValidationError" not in out and "ValidationError" not in out:
            return "error: " + (out.strip().splitlines() or ["no output"])[-1][:200]
        return False


TOOLS = {"cddlc": (Cddlc, "CDDLC"), "anweiss": (Anweiss, "CDDL_RS"),
         "cabo": (Cabo, "CDDL_RB"), "zcbor": (Zcbor, "ZCBOR")}


def tool_exe(name):
    if name == "cddlc":
        return find("CDDLC") or str(ROOT / "target" / "debug" / "cddlc")
    if name == "anweiss":
        return find("CDDL_RS", "cddl")
    if name == "cabo":
        return find("CDDL_RB")
    return find("ZCBOR", "zcbor")


def generated(cddlc, tools, schema, flat, inst, tmp, sname, a, pool):
    """Values the gem generates for each type that `cddlc validate --edn`
    rejects (or the gem's errors making them)."""
    cabo = next((t for t in tools if t.name == "cabo"), None)
    if cabo is None:
        return []
    out = []
    total = 0

    def one(ty, k):
        rooted = tmp / f"{sname}.gen.{k}.cddl"
        rooted.write_text(f"cddlc-check-root = {ty}\n\n{flat}")
        p, err = cabo.run([cabo.exe, str(rooted), "generate", str(a.generate)])
        if err or p.returncode != 0:
            return ty, None, err or (p.stderr.strip().splitlines() or ["failed"])[-1][:200]
        return ty, [l for l in p.stdout.splitlines() if l.strip()], None

    futs = [pool.submit(one, ty, k) for k, ty in enumerate(inst["types"])]
    for f in futs:
        ty, values, err = f.result()
        if err:
            out.append({"schema": inst["schema"], "type": ty, "tool": "cabo", "kind": "generated",
                        "index": None, "seed": None, "breaks": None, "diag": None, "cbor": "",
                        "got": f"couldn't generate: {err}"})
            continue
        for i, v in enumerate(values):
            total += 1
            e = tmp / f"{sname}.gen.{ty}.{i}.edn"
            e.write_text(v)
            p = subprocess.run([cddlc, "validate", "--cddl", schema, "--type", ty, "--edn", str(e)],
                               capture_output=True, text=True)
            if ": OK (" not in p.stdout:
                why = (p.stdout + p.stderr).strip().splitlines()
                out.append({"schema": inst["schema"], "type": ty, "tool": "cddlc", "kind": "generated",
                            "index": i, "seed": None, "breaks": None, "diag": v, "cbor": "",
                            "got": "rejected: " + " / ".join(why[1:3] or why[:1])[:300]})
    rejected = sum(1 for d in out if d["tool"] == "cddlc")
    print(f"{sname:28} {'cabo→cddlc':8} generated {total - rejected}/{total} accepted by cddlc")
    return out


def flatten(cddlc, schema):
    p = subprocess.run([cddlc, "flatten", schema], capture_output=True, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"cddlc flatten {schema}: {p.stderr.strip()}")
    return p.stdout


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("instances", nargs="+")
    ap.add_argument("--tools", default="")
    ap.add_argument("--json", dest="json_out")
    ap.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 4)
    ap.add_argument("--timeout", type=float, default=30)
    ap.add_argument("--generate", type=int, default=0)
    a = ap.parse_args()

    names = [t for t in a.tools.split(",") if t] or list(TOOLS)
    tools = []
    for n in names:
        if n not in TOOLS:
            print(f"cross-validate: no tool {n} ({', '.join(TOOLS)})", file=sys.stderr)
            return 2
        exe = tool_exe(n)
        if not exe or not Path(exe).exists():
            if a.tools:
                print(f"cross-validate: {n} not found (set ${TOOLS[n][1]})", file=sys.stderr)
                return 2
            print(f"SKIP {n}: not found (set ${TOOLS[n][1]})")
            continue
        tools.append(TOOLS[n][0](exe, a.timeout))
    cddlc = tool_exe("cddlc")
    if a.generate:
        h = subprocess.run([cddlc, "validate", "--help"], capture_output=True, text=True)
        if "--edn" not in h.stdout:
            print(f"cross-validate: --generate needs a cddlc with `validate --edn` ({cddlc})",
                  file=sys.stderr)
            return 2
        if not any(t.name == "cabo" for t in tools):
            print("cross-validate: --generate needs the gem (set $CDDL_RB)", file=sys.stderr)
            return 2

    report = []
    all_agree = True
    with tempfile.TemporaryDirectory(prefix="cddlc-xval-") as tmp, \
            concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        tmp = Path(tmp)
        for ipath in a.instances:
            inst = json.loads(Path(ipath).read_text())
            schema = str((ROOT / inst["schema"]).resolve()) if not Path(inst["schema"]).is_absolute() else inst["schema"]
            sname = Path(schema).stem
            flat = flatten(cddlc, schema)
            jobs = []
            for ty, sets in inst["types"].items():
                rooted = tmp / f"{sname}.{len(jobs)}.{ty}.cddl"
                rooted.write_text(f"cddlc-check-root = {ty}\n\n{flat}")
                for want, key in ((True, "valid"), (False, "invalid")):
                    for k, case in enumerate(sets.get(key, [])):
                        f = tmp / f"{sname}.{ty}.{key}.{k}.cbor"
                        f.write_bytes(bytes.fromhex(case["cbor"]))
                        for t in tools:
                            jobs.append((t, ty, key, k, want, case,
                                         pool.submit(t.check, schema, ty, str(f), str(rooted))))
            per_tool = {t.name: {"valid": [0, 0], "invalid": [0, 0], "errors": 0} for t in tools}
            for t, ty, key, k, want, case, fut in jobs:
                got = fut.result()
                s = per_tool[t.name]
                s[key][1] += 1
                if got is want:
                    s[key][0] += 1
                    continue
                if isinstance(got, str):
                    s["errors"] += 1
                all_agree = False
                report.append({
                    "schema": inst["schema"], "type": ty, "tool": t.name, "kind": key,
                    "index": k, "seed": case.get("seed"), "breaks": case.get("breaks"),
                    "diag": case.get("diag"), "cbor": case["cbor"],
                    "got": got if isinstance(got, str) else ("accepted" if got else "rejected"),
                })
            if a.generate:
                gen = generated(cddlc, tools, schema, flat, inst, tmp, sname, a, pool)
                report.extend(gen)
                all_agree &= not gen
            for t in tools:
                s = per_tool[t.name]
                print(f"{sname:28} {t.name:8} valid {s['valid'][0]}/{s['valid'][1]} accepted, "
                      f"invalid {s['invalid'][0]}/{s['invalid'][1]} rejected, {s['errors']} couldn't say")
    for d in report:
        what = f" ({d['breaks']})" if d["breaks"] else ""
        print(f"DISAGREE {d['tool']} {Path(d['schema']).stem} {d['type']} {d['kind']}#{d['index']}"
              f"{what}: {d['got']}: {d['diag'] or d['cbor']}")
    if a.json_out:
        Path(a.json_out).write_text(json.dumps(report, indent=1) + "\n")
    return 0 if all_agree else 1


if __name__ == "__main__":
    sys.exit(main())
