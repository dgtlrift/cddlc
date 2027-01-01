"""scripts/test-all.sh runs what the PR checks run (.github/workflows): a run
that passes here with --ci passes there. Every `run:` of a workflow a pull
request starts is either a test-all step or named below with why it isn't,
and each build-tests matrix entry's build and corpus tests are its language's
steps. A step added to CI fails this until test-all.sh runs it too."""

import os
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"

# A `run:` (its text contains the key) and the test-all step that does the
# same, as `group kind arg` from `test-all.sh --list`; or None and why not.
RUNS = [
    # big-endian.yml, first, as its steps also contain the keys below.
    ("s390x-linux-gnu-gcc -O2 -o", "big-endian byte-order", {"big-endian.yml"}),
    ("--target s390x-unknown-linux-gnu", "big-endian be-snapshot", {"big-endian.yml"}),
    ("scripts/snapshot.sh", "big-endian be-snapshot", {"big-endian.yml"}),
    ("--test build_validation", None, {"big-endian.yml"}),  # BigEndian, below
    ("scripts/interop.sh ${{ matrix.lang }}", None, {"big-endian.yml"}),  # BigEndian, below
    ("cargo fmt --all --check", "workspace fmt"),
    ("git ls-files --eol", "workspace eol"),
    ("cargo test --verbose", "workspace workspace"),
    ("cargo test --workspace --no-fail-fast", "workspace workspace"),
    ("cargo check -p cddlc --lib --no-default-features", "workspace features"),
    ("python3 -m unittest discover -s scripts/tests", "workspace scripts"),
    ('scripts/snapshot.sh "$RUNNER_TEMP/snapshot"', "workspace snapshot"),
    ("cargo package --workspace --exclude backend-buildtest", "package package"),
    ("build_rs_end_to_end", "package build-rs"),
    ("scripts/check-generated-format.sh", "format format"),
    # Per language, below (BuildTests): only these two workflows' matrices.
    ("--test build_validation", None, {"rust.yml", "platforms.yml"}),
    ("--test corpus_build", None, {"rust.yml"}),
    ("scripts/interop.sh ${{ matrix.lang }}", None, {"rust.yml"}),
    ("examples/coap/run.sh -s loopback,local java python go c cpp csharp rust", "java coap loopback,local"),
    ("examples/coap/run.sh --no-build -s load", "java coap load"),
    ("versitygw", "java coap s3"),
    # test-all builds before its groups start.
    ("cargo build", None),
    # The workflows' own test-all.sh run, on macOS and Windows.
    ("scripts/test-all.sh", None),
    # Platforms against each other: CDDLC_TEST_PLATFORMS does it here.
    ("scripts/snapshot.sh --compare", None),
    # Installing a tool or printing its version.
    ("pip install", None),
    ("npm install --prefix", None),
    ("typos/releases/download", None),
    ("apt-get install", None),
    ("brew install", None),
    ("--version", None),
]


def pr_workflows():
    for f in sorted(WORKFLOWS.glob("*.yml")):
        text = f.read_text()
        if re.search(r"^\s+pull_request:", text, re.M):
            yield f, text


def runs(text):
    """Each `run:`'s command, a block's lines joined."""
    lines = text.splitlines()
    i = 0
    while i < len(lines):
        m = re.match(r"^(\s*)(?:- )?run:\s*(.*)$", lines[i])
        i += 1
        if not m:
            continue
        indent, body = len(m.group(1)), m.group(2).strip()
        if body in ("|", ">", ""):
            block = []
            while i < len(lines) and (not lines[i].strip() or len(lines[i]) - len(lines[i].lstrip()) > indent):
                block.append(lines[i].strip())
                i += 1
            body = " ".join(b for b in block if b and not b.startswith("#"))
        # `defaults: run: shell: bash` is no command.
        if body and not re.match(r"shell:\s*\w+$", body):
            yield body


def listed(*groups):
    # big-endian runs only when named.
    groups = groups or ("rust", "nodejs", "java", "dart", "cpp", "csharp", "c", "workspace", "python",
                        "go", "lua", "php", "swift", "package", "format", "big-endian")
    out = subprocess.run(["bash", str(ROOT / "scripts" / "test-all.sh"), "--list", *groups],
                         capture_output=True, text=True, check=True, cwd=ROOT).stdout
    return set(out.splitlines())


# On Windows, `bash` from Python can be WSL's, which can't open the script's
# path; the workflows are the same everywhere, and Linux CI checks them.
@unittest.skipIf(os.name == "nt", "checked on Linux")
class Runs(unittest.TestCase):
    def test_every_run_is_a_step_or_says_why_not(self):
        steps = listed()
        for f, text in pr_workflows():
            for body in runs(text):
                match = next((r[1] for r in RUNS if r[0] in body and (len(r) < 3 or f.name in r[2])), "unknown")
                with self.subTest(workflow=f.name, run=body[:100]):
                    self.assertNotEqual(match, "unknown",
                                        "a CI step test-all.sh doesn't run: add it to scripts/test-all.sh "
                                        "and to RUNS in scripts/tests/test_ci_parity.py")
                    if match:
                        self.assertIn(match, steps)

    def test_the_typos_job_is_a_step(self):
        rust = (WORKFLOWS / "rust.yml").read_text()
        self.assertIn("crate-ci/typos@", rust)
        self.assertIn("workspace typos", listed("workspace"))


@unittest.skipIf(os.name == "nt", "checked on Linux")
class BuildTests(unittest.TestCase):
    def matrix(self):
        rust = (WORKFLOWS / "rust.yml").read_text()
        job = rust[rust.index("\n  build-tests:"):]
        return re.findall(r"- lang: (\w+)\n\s+tests: ([^\n]+)\n\s+corpus: ([^\n]+)", job), job

    def test_each_language_runs_its_build_corpus_and_interop_tests(self):
        entries, job = self.matrix()
        self.assertGreaterEqual(len(entries), 12)
        # Interop runs for every language but Dart.
        self.assertIn("if: matrix.lang != 'dart'\n      run: scripts/interop.sh", job)
        for lang, tests, corpus in entries:
            steps = listed(lang)
            with self.subTest(lang=lang):
                for t in tests.split():
                    self.assertIn(f"{lang} build {t.removeprefix('test_build_')}", steps)
                for c in corpus.split():
                    self.assertIn(f"{lang} corpus {c.removeprefix('corpus_')}", steps)
                if lang != "dart":
                    self.assertIn(f"{lang} interop {lang}", steps)


    def test_the_other_platforms_build_tests_are_linuxs_too(self):
        # platforms.yml runs a subset of the same tests on macOS and Windows.
        plat = (WORKFLOWS / "platforms.yml").read_text()
        steps = listed()
        for lang, tests in re.findall(r"lang: (\w+), tests: ([^}]+)\}", plat):
            for t in tests.split():
                with self.subTest(lang=lang, test=t):
                    self.assertIn(f"{lang} build {t.removeprefix('test_build_')}", steps)


@unittest.skipIf(os.name == "nt", "checked on Linux")
class BigEndian(unittest.TestCase):
    def test_each_cross_built_language_runs_its_build_and_interop_tests(self):
        be = (WORKFLOWS / "big-endian.yml").read_text()
        entries = re.findall(r"- lang: (\w+)\n\s+tests: ([^\n]+)", be)
        self.assertEqual({lang for lang, _ in entries}, {"c", "cpp"})
        self.assertIn("CMAKE_TOOLCHAIN_FILE: ${{ github.workspace }}/ci/s390x-linux-gnu.cmake", be)
        steps = listed("big-endian")
        for lang, tests in entries:
            with self.subTest(lang=lang):
                for t in tests.split():
                    self.assertIn(f"big-endian be-build {t.removeprefix('test_build_')}", steps)
                self.assertIn(f"big-endian be-interop {lang}", steps)


if __name__ == "__main__":
    unittest.main()
