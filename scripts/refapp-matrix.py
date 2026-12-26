#!/usr/bin/env python3
"""Interop matrix of the reference applications (dgtlrift/cddlc#163, #164).

    scripts/refapp-matrix.py SCHEMA.cddl [--langs cpp,csharp,python,php,go,java,java-ee,nodejs,...] [--work DIR]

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

try:
    import cbor2
except ImportError:  # ensure_cbor2() says how to get it
    cbor2 = None

ROOT = Path(__file__).resolve().parent.parent

_CBOR2_CHECK = "import cbor2; cbor2.loads(b'\\xa0', semantic_decoders={})"


def ensure_cbor2(argv, python=None):
    """cbor2 >= 6 (the Python backend's runtime), which these scripts use to
    compare values. Without it here, the script runs again under `python`
    (its --python) or CDDLC_PYTHON, the first that has it; otherwise it says
    how to install it and exits 2."""
    if cbor2 is not None:
        try:
            cbor2.loads(b"\xa0", semantic_decoders={})
            return
        except TypeError:  # cbor2 < 6: no semantic_decoders
            pass
    # Not resolved: a virtual environment's python is a link to the system's,
    # with its own packages. The marker stops a second switch.
    for other in (python, os.environ.get("CDDLC_PYTHON")):
        if other and shutil.which(other) and not os.environ.get("CDDLC_SCRIPT_SWITCHED"):
            if subprocess.run([other, "-c", _CBOR2_CHECK], capture_output=True).returncode == 0:
                os.environ["CDDLC_SCRIPT_SWITCHED"] = "1"
                os.execv(shutil.which(other), [other] + argv)
    have = "an older cbor2" if cbor2 is not None else "no cbor2"
    print(f"""{Path(argv[0]).name}: needs the Python package cbor2>=6.0, and {sys.executable} has {have}.
Install it, in a virtual environment for example:
    python3 -m venv ~/.venvs/cddlc && ~/.venvs/cddlc/bin/pip install 'cbor2>=6.0' pytest
    export CDDLC_PYTHON=~/.venvs/cddlc/bin/python
then run the script again with --python ~/.venvs/cddlc/bin/python, or with
CDDLC_PYTHON set: it uses that Python.""", file=sys.stderr)
    sys.exit(2)


def ensure_tools(cddlc, langs, python):
    """The languages whose toolchains are here. A missing one is reported with
    the commands that install it (cddlc-toolchains, as interop.sh does) and
    left out. Exits 2 if cddlc itself isn't built."""
    if not Path(cddlc).is_file():
        print(f"{Path(sys.argv[0]).name}: no cddlc at {cddlc}: build it with `cargo build`, or pass --cddlc PATH",
              file=sys.stderr)
        sys.exit(2)
    checker = Path(cddlc).with_name("cddlc-toolchains")
    if not checker.is_file():
        return langs
    here = []
    for lang in langs:
        r = subprocess.run([str(checker), "--check", base_lang(lang)], capture_output=True, text=True,
                           env=dict(os.environ, CDDLC_PYTHON=python))
        if r.returncode == 0:
            here.append(lang)
        else:
            print(f"{lang}: skipped, toolchain missing\n{(r.stdout + r.stderr).rstrip()}\n", file=sys.stderr)
    return here

# Every tag as a plain CBORTag: cbor2 turns some into its own objects (tag 1
# into a datetime), which fails for an epoch no datetime holds, and drops
# 55799. The comparison is of the data, not of what cbor2 makes of it.
_RAW_TAGS = {t: (lambda tag: lambda value, _immutable: cbor2.CBORTag(tag, value))(t)
             for t in list(range(0, 1100)) + [55799]}


def loads(data):
    return cbor2.loads(data, semantic_decoders=_RAW_TAGS)


def run(cmd, **kw):
    # An application's output that isn't UTF-8 (a message quoting the bytes it
    # read) is reported, not a crash of the script.
    return subprocess.run(cmd, capture_output=True, text=True, errors="replace", **kw)


# A language's variants: the same application, generated with other options.
VARIANTS = {"java-ee": ("java", ["--java-flavor", "ee"])}


def base_lang(lang):
    """The language a variant (`java-ee`) is generated in."""
    return VARIANTS.get(lang, (lang, []))[0]


def build(lang, schema, work, cddlc, python, include_dirs=(), extra=()):
    """Generates and builds one language's application; returns how to run it.
    `extra`: more `cddlc generate` options (`--dcbor`)."""
    out = work / lang
    includes = [a for d in include_dirs for a in ("--include-dir", str(d))]
    variant, (lang, options) = lang, VARIANTS.get(lang, (lang, []))
    r = run([cddlc, "generate", str(schema), "-l", lang, "--interop", "--interop-langs", lang, "-o", str(out)]
            + options + list(extra) + includes)
    if r.returncode:
        raise SystemExit(f"{variant}: generate failed\n{r.stderr}")
    name = schema.stem
    # Dart's package is snake_case (`iot_sensor_cbor`).
    pkg = next(out.glob(f"{name}-cbor*"), None) or next(out.glob("*_cbor"))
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
    if lang == "c":
        # An executable beside the library's test (dgtlrift/cddlc#164).
        shutil.copy(app / "refapp.c", pkg / "test" / "refapp.c")
        cmake = (pkg / "CMakeLists.txt").read_text()
        lib = next(l.split()[1].rstrip(")") for l in cmake.splitlines() if l.startswith("target_link_libraries(test_roundtrip"))
        (pkg / "CMakeLists.txt").write_text(cmake + f"\nadd_executable(refapp test/refapp.c)\ntarget_link_libraries(refapp {lib})\n")
        for step in (["cmake", "-S", str(pkg), "-B", str(pkg / "build")], ["cmake", "--build", str(pkg / "build"), "--target", "refapp"]):
            r = run(step)
            if r.returncode:
                raise SystemExit(f"c: {' '.join(step)} failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return [str(pkg / "build" / "refapp")], None
    if lang == "csharp":
        shutil.copytree(app / "refapp", pkg / "refapp", dirs_exist_ok=True)
        r = run(["dotnet", "build", str(pkg / "refapp"), "-c", "Release", "--nologo", "-v", "q", "-o", str(pkg / "refapp" / "out")])
        if r.returncode:
            raise SystemExit(f"csharp: build failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return ["dotnet", str(pkg / "refapp" / "out" / "refapp.dll")], None
    if lang == "php":
        # The app loads the package's classes with Composer's autoloader,
        # which dump-autoload writes without fetching anything.
        shutil.copy(app / "refapp.php", pkg / "refapp.php")
        r = run(["composer", "dump-autoload", "-q", "--no-interaction"], cwd=pkg)
        if r.returncode:
            raise SystemExit(f"php: composer dump-autoload failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return ["php", str(pkg / "refapp.php")], None
    if lang == "swift":
        # An executable target in the generated package, which imports the
        # library (dgtlrift/cddlc#173).
        (pkg / "Sources" / "refapp").mkdir(parents=True, exist_ok=True)
        shutil.copy(app / "refapp" / "main.swift", pkg / "Sources" / "refapp" / "main.swift")
        manifest = (pkg / "Package.swift").read_text()
        library = manifest.split('.library(name: "', 1)[1].split('"', 1)[0]
        (pkg / "Package.swift").write_text(
            manifest + f'\npackage.targets.append(.executableTarget(name: "refapp", dependencies: ["{library}"], path: "Sources/refapp"))\n')
        r = run(["swift", "build", "--product", "refapp"], cwd=pkg)
        if r.returncode:
            raise SystemExit(f"swift: swift build failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        r = run(["swift", "build", "--product", "refapp", "--show-bin-path"], cwd=pkg)
        return [str(Path(r.stdout.strip()) / "refapp")], None
    if lang == "go":
        # A main package in the generated module, which it imports.
        (pkg / "cmd" / "refapp").mkdir(parents=True, exist_ok=True)
        shutil.copy(app / "refapp" / "main.go", pkg / "cmd" / "refapp" / "main.go")
        for step in (["go", "mod", "tidy"], ["go", "build", "-o", str(pkg / "refapp"), "./cmd/refapp"]):
            r = run(step, cwd=pkg)
            if r.returncode:
                raise SystemExit(f"go: {' '.join(step)} failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return [str(pkg / "refapp")], None
    if lang == "nodejs":
        # A module in the generated package, built with it (dgtlrift/cddlc#164).
        shutil.copy(app / "refapp.ts", pkg / "src" / "refapp.ts")
        for step in (["npm", "install", "--no-audit", "--no-fund", "--prefer-offline", "-q"], ["npx", "tsc"]):
            r = run(step, cwd=pkg)
            if r.returncode:
                raise SystemExit(f"nodejs: {' '.join(step)} failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return ["node", str(pkg / "dist" / "src" / "refapp.js")], None
    if lang == "java":
        # A class in the generated package, run with the library's classpath.
        src = app / "RefApp.java"
        package = next(l.split()[1].rstrip(";") for l in src.read_text().splitlines() if l.startswith("package "))
        dest = pkg / "src" / "main" / "java" / Path(*package.split("."))
        shutil.copy(src, dest / "RefApp.java")
        for step in (["mvn", "-q", "-B", "-ntp", "-DskipTests", "package"],
                     ["mvn", "-q", "-B", "-ntp", "dependency:build-classpath", "-Dmdep.outputFile=cp.txt"]):
            r = run(step, cwd=pkg)
            if r.returncode:
                raise SystemExit(f"java: {' '.join(step)} failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        cp = (pkg / "cp.txt").read_text().strip()
        return ["java", "-cp", f"{pkg / 'target' / 'classes'}{os.pathsep}{cp}", f"{package}.RefApp"], None
    if lang == "rust":
        # A binary in the generated crate (dgtlrift/cddlc#164).
        (pkg / "src" / "bin").mkdir(parents=True, exist_ok=True)
        shutil.copy(app / "refapp.rs", pkg / "src" / "bin" / "refapp.rs")
        r = run(["cargo", "build", "-q", "--bin", "refapp"], cwd=pkg)
        if r.returncode:
            raise SystemExit(f"rust: cargo build failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return [str(pkg / "target" / "debug" / "refapp")], None
    if lang == "dart":
        # An executable from the package's bin/refapp.dart (dgtlrift/cddlc#164).
        (pkg / "bin").mkdir(parents=True, exist_ok=True)
        shutil.copy(app / "refapp.dart", pkg / "bin" / "refapp.dart")
        for step in (["dart", "pub", "get", "--offline"], ["dart", "compile", "exe", "bin/refapp.dart", "-o", "refapp"]):
            r = run(step, cwd=pkg)
            if r.returncode and step[1] == "pub":
                r = run(["dart", "pub", "get"], cwd=pkg)
            if r.returncode:
                raise SystemExit(f"dart: {' '.join(step)} failed\n{r.stdout[-3000:]}{r.stderr[-3000:]}")
        return [str(pkg / "refapp")], None
    if lang == "lua":
        # A script beside the generated module, found on LUA_PATH (dgtlrift/cddlc#164).
        env = dict(os.environ, LUA_PATH=f"{pkg / 'src'}/?.lua;;")
        # Lua 5.3 or later: a plain `lua` may be 5.1.
        lua = next((x for x in ("lua5.4", "lua54", "lua5.3", "lua") if shutil.which(x)), "lua")
        return [lua, str(app / "refapp.lua")], env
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
    p.add_argument("--langs", default="cpp,csharp,python,php,go,java,java-ee,nodejs,rust,c,lua,dart,swift")
    p.add_argument("--work", type=Path)
    p.add_argument("--cddlc", default=str(ROOT / "target" / "debug" / "cddlc"))
    p.add_argument("--python", default=os.environ.get("CDDLC_PYTHON", sys.executable))
    if len(sys.argv) == 1:
        p.print_help()
        return 2
    a = p.parse_args()
    ensure_cbor2(sys.argv, a.python)
    langs = ensure_tools(a.cddlc, [l for l in a.langs.split(",") if l], a.python)
    if not langs:
        return 2
    work = a.work or Path(tempfile.mkdtemp(prefix="refapp-matrix-"))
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
