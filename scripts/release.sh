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
    # Every crate but the build tests, in dependency order.
    exec cargo publish --workspace --exclude backend-buildtest --locked
    ;;
  *)
    echo "usage: scripts/release.sh pr | release | binary | publish | preview" >&2
    exit 2
    ;;
esac
