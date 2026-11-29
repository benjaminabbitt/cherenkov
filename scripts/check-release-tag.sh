#!/usr/bin/env bash
# Refuse a release tag that is not v<version of the `cherenkov` crate>.
# usage: scripts/check-release-tag.sh <tag>          (e.g. v0.2.0)
# Needs cargo and jq. Exits 0 when they agree, 1 otherwise.
set -euo pipefail

tag="${1:?usage: check-release-tag.sh <tag>}"
version="$(cargo metadata --locked --no-deps --format-version 1 \
    | jq -r '.packages[] | select(.name == "cherenkov") | .version')"

if [ -z "$version" ]; then
    echo "check-release-tag: no package named cherenkov in the workspace" >&2
    exit 1
fi
if [ "$tag" != "v$version" ]; then
    echo "check-release-tag: tag $tag does not match the cherenkov crate version $version (expected v$version)" >&2
    exit 1
fi
echo "ok   tag $tag matches cherenkov $version"
