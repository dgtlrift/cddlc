#!/bin/sh
# cddlc's releases with release-plz (release-plz.toml), and the static binary attached to
# each. Needs release-plz, a Rust toolchain (rustup) and gh on the PATH, and GIT_TOKEN
# (for example "$(gh auth token)").
#   scripts/release.sh pr       opens or updates the release PR: next version, CHANGELOG.md
#   scripts/release.sh release  after that PR is merged: tags v<version>, makes the release
#   scripts/release.sh binary   builds the x86_64 musl binary of the tag at HEAD and
#                               attaches it, with its .sha256, to that tag's release
#   scripts/release.sh publish  publishes every crate of the tag at HEAD to crates.io
#                               (needs CARGO_REGISTRY_TOKEN; dgtlrift/cddlc#111)
#   scripts/release.sh preview  writes the next version and changelog locally, to look at
# Release PRs come only from here (Actions may not open pull requests); once one is merged,
# .github/workflows/release-plz.yml makes the release, attaches the binary and publishes
# the crates (when the repository has a CARGO_REGISTRY_TOKEN secret), or the commands
# above do.
set -eu
cd "$(dirname "$0")/.."
target=x86_64-unknown-linux-musl
# The crates to publish, `name@version`, each after the workspace crates it
# depends on (backend-buildtest isn't published).
publish_order() {
  cargo metadata --no-deps --format-version 1 | python3 -c '
import json, sys
pkgs = {p["name"]: p for p in json.load(sys.stdin)["packages"] if p["name"] != "backend-buildtest"}
done, order = set(), []
def visit(n):
    if n in done:
        return
    done.add(n)
    for d in pkgs[n]["dependencies"]:
        if d["name"] in pkgs and d.get("kind") != "dev":
            visit(d["name"])
    order.append(n)
for n in sorted(pkgs):
    visit(n)
print(" ".join(n + "@" + pkgs[n]["version"] for n in order))
'
}

case "${1:-}" in
  pr) exec release-plz release-pr --git-token "${GIT_TOKEN:?set GIT_TOKEN}" --forge github ;;
  release) exec release-plz release --git-token "${GIT_TOKEN:?set GIT_TOKEN}" --forge github ;;
  preview) exec release-plz update ;;
  binary)
    tag="$(git describe --tags --exact-match HEAD)"
    rustup target add "$target" >/dev/null
    cargo build --release --locked --target "$target" -p cddlc
    asset="cddlc-$tag-$target"
    out="$(mktemp -d)"
    mkdir "$out/$asset"
    cp "target/$target/release/cddlc" LICENSE README.md "$out/$asset/"
    tar -czf "$out/$asset.tar.gz" -C "$out" "$asset"
    (cd "$out" && sha256sum "$asset.tar.gz" > "$asset.tar.gz.sha256")
    GH_TOKEN="${GIT_TOKEN:?set GIT_TOKEN}" gh release upload "$tag" \
      "$out/$asset.tar.gz" "$out/$asset.tar.gz.sha256" --clobber
    cat "$out/$asset.tar.gz.sha256"
    ;;
  publish)
    # Only a released version: the crates' versions are the tag's.
    git describe --tags --exact-match HEAD >/dev/null
    : "${CARGO_REGISTRY_TOKEN:?set CARGO_REGISTRY_TOKEN}"
    # Every crate but the build tests, one at a time in dependency order, so a
    # run that stops can be run again: a crate already on crates.io at this
    # version is skipped, and crates.io's limit on new crates (a few at once,
    # then about one every ten minutes) is waited out.
    crates="$(publish_order)"
    for crate in $crates; do
      name="${crate%@*}" version="${crate#*@}"
      if curl -fsS -o /dev/null -A 'cddlc-release (github.com/dgtlrift/cddlc)' \
          "https://crates.io/api/v1/crates/$name/$version" 2>/dev/null; then
        echo "release: $name $version is on crates.io already"
        continue
      fi
      waits=0
      until out="$(cargo publish -p "$name" --locked 2>&1)"; do
        printf '%s\n' "$out"
        case "$out" in
          *"429"*|*"Too Many Requests"*|*"too many new crates"*)
            waits=$((waits + 1))
            [ "$waits" -le 12 ] || { echo "release: $name: still rate-limited" >&2; exit 1; }
            echo "release: crates.io's limit on new crates; trying $name again in 10 minutes"
            sleep 600 ;;
          *) exit 1 ;;
        esac
      done
      printf '%s\n' "$out" | tail -2
    done
    ;;
  *)
    echo "usage: scripts/release.sh pr | release | binary | publish | preview" >&2
    exit 2
    ;;
esac
