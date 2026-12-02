#!/bin/sh
# Starts a release of Kinopub from macOS, as scripts/release.ps1 does on
# Windows: the tests, the version set, a commit and a tag (pushed). The
# tag's workflow (.github/workflows/release.yml) builds the Windows files and
# the macOS app and publishes the GitHub release.
#
#   scripts/release.sh 0.7.0 ["what changed"]
set -eu
cd "$(dirname "$0")/.."
VERSION=${1:?version like 0.7.0}
NOTES=${2:-"Kinopub $VERSION"}
echo "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "version like 0.7.0" >&2; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "commit or stash the changes first" >&2; exit 1; }
[ -z "$(git tag -l "v$VERSION")" ] || { echo "v$VERSION is already tagged" >&2; exit 1; }

# Nothing goes out with a failing test (the keychain's own is left out).
cargo test -p kinopub -p kinopub-core -p kp -- --skip credential_round_trip

# The version, in the workspace and its lock (no other package changes).
sed -i '' "s/^version = \".*\"/version = \"$VERSION\"/" Cargo.toml
cargo update --workspace

git add Cargo.toml Cargo.lock
git commit -q -m "release: $VERSION"
printf 'Kinopub %s\n\n%s\n' "$VERSION" "$NOTES" | git tag -a "v$VERSION" -F -
git push origin HEAD
git push origin "v$VERSION"
echo "Tagged v$VERSION: the release is built and published by GitHub Actions"
