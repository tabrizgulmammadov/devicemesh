#!/bin/sh
# Copy a signed release from the private repository to devicemesh-releases, by hand
# (owner decision of 2026-12-14, docs/RELEASE_REPOSITORY.md). Linux and macOS.
#   sh scripts/release/publish-release.sh 0.1.0
# Needs: gh (signed in), minisign 2, this repository with docs/minisign.pub.
set -eu

v=${1:?usage: publish-release.sh X.Y.Z}
v=${v#v}
echo "$v" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "The version must be X.Y.Z." >&2; exit 2; }

pub=$(cd "$(dirname "$0")/../../docs" && pwd)/minisign.pub
[ -f "$pub" ] || { echo "$pub is missing." >&2; exit 1; }
case "$(minisign -v 2>&1)" in
  "minisign 2"*) ;;
  *) echo "minisign 2 is needed (docs/RELEASE_KEY.md)." >&2; exit 1 ;;
esac

dir=$(mktemp -d)
gh release download "v$v" --repo tabrizgulmammadov/devicemesh --dir "$dir"
cd "$dir"

n=0
for f in *; do
  case $f in *.minisig2 | *.minisig) continue ;; esac
  minisign -V -q -m "$f" -p "$pub" || { echo "The signature of $f does not verify. Nothing was published." >&2; exit 1; }
  echo "verified: $f"
  n=$((n + 1))
done
[ -f SHA256SUMS ] || { echo "SHA256SUMS is missing. Nothing was published." >&2; exit 1; }

echo
echo "$n files verified in $dir."
printf 'Publish v%s in devicemesh-releases? Releases there cannot be changed later. [y/N] ' "$v"
read -r answer
[ "$answer" = y ] || [ "$answer" = Y ] || { echo "Nothing was published."; exit 0; }

# shellcheck disable=SC2035 # release file names have no spaces and none starts with a dash
gh release create "v$v" * --repo tabrizgulmammadov/devicemesh-releases \
  --title "DeviceMesh agent $v" \
  --notes "Signed DeviceMesh agent $v. Verify each file with minisign and the release key in README.md."
