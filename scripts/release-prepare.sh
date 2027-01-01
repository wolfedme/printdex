#!/usr/bin/env bash
# Prepares a release on the checked-out commit (release.yml runs it): works
# out the next version from the conventional commits since the last tag with
# git-cliff, bumps the workspace version, rewrites CHANGELOG.md and commits
# "chore(release): vX.Y.Z". Pushing and tagging are left to the caller.
# Needs git-cliff.
#
# Prints `version=X.Y.Z`, or `version=` when there is nothing to release.
set -euo pipefail

current=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
last=$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || true)
next=$(git cliff --bumped-version 2>/dev/null)
version="${next#v}"

if [[ -n "$last" && "$next" == "$last" ]]; then
  echo "No feat/fix/perf/build commits since $last: nothing to release."
  echo "version="
  exit 0
fi

# Workspace version, and the workspace crates' entries in Cargo.lock.
if [[ "$current" != "$version" ]]; then
  sed -i "/^\[workspace.package\]/,/^\[/ s/^version = \".*\"/version = \"$version\"/" Cargo.toml
  awk -v v="$version" '
    /^name = "printdex(-[a-z]+)?"$/ { print; getline; if ($0 ~ /^version = /) $0 = "version = \"" v "\""; }
    { print }
  ' Cargo.lock > Cargo.lock.new && mv Cargo.lock.new Cargo.lock
  grep -q "^version = \"$version\"" Cargo.toml || { echo "::error::could not bump Cargo.toml"; exit 1; }
fi

git cliff --tag "$next" -o CHANGELOG.md

git add Cargo.toml Cargo.lock CHANGELOG.md
# [skip ci]: release.yml has run every check on this commit, so the pull
# request that brings it into dev doesn't need to (and would wait for a
# manual "Approve and run").
git commit -q -m "chore(release): $next" -m "[skip ci]"
echo "Prepared $next (previous: ${last:-none})."
echo "version=$version"
