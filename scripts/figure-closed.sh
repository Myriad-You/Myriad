#!/bin/sh
# Puts the closed figure bundle in figure/: the public mechanism the figure/ submodule pins, with Myriad's direction
# and closed entries, as merope-figure-kit's scripts/closed-bundle.mjs builds it at the commit figure.closed names. The
# kit's rig tools stay out of it (--without-rig): the site plays figures and makes none. The deployed site is built
# from the bundle; a build of figure/ as it is plays figures with the default direction. The bundle's package.json has
# the same dependency fields as the public one, so frontend/pnpm-lock.yaml installs either.
#
# The merope-figure-kit checkout comes from $FIGURE_CLOSED_DIR (a developer's clone) or ./.figure-closed (where the deploy
# job checks it out with its deploy key). Without one this fails: nothing is built from the public figure by mistake.
#
#   scripts/figure-closed.sh                 swap figure/ for the closed bundle
#   git submodule update --force figure && git -C figure clean -fd
#                                            put the public figure/ back (the update first brings back its .gitignore,
#                                            so the clean leaves figure/node_modules)
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
fail() {
  echo "figure-closed: $*" >&2
  exit 1
}

rev=$(tr -d ' \n' < "$root/figure.closed")
# One full commit: a branch or tag name would build from wherever it has moved to.
printf '%s' "$rev" | grep -Eq '^[0-9a-f]{40}$' || fail "figure.closed must hold one full merope-figure-kit commit (40 hex characters), not '$rev'"
src=${FIGURE_CLOSED_DIR:-$root/.figure-closed}
[ -e "$src/.git" ] || fail "no merope-figure-kit checkout at $src: set FIGURE_CLOSED_DIR to a clone (developer), or give the deploy job FIGURE_CLOSED_DEPLOY_KEY"

git -C "$src" cat-file -e "$rev^{commit}" 2>/dev/null || git -C "$src" fetch --quiet origin "$rev" \
  || fail "merope-figure-kit has no commit $rev (figure.closed)"

work=$(mktemp -d)
cleanup() {
  [ -d "$work/merope" ] && git -C "$src" worktree remove --force "$work/merope" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

# The bundle script reads its own repository's HEAD: run it from a checkout at the pinned commit.
if [ "$(git -C "$src" rev-parse HEAD)" = "$rev" ]; then
  closed=$src
else
  git -C "$src" worktree add --quiet --detach "$work/merope" "$rev"
  closed=$work/merope
fi

[ "$(git -C "$closed" rev-parse HEAD)" = "$rev" ] || fail "the merope-figure-kit checkout is not at $rev"
node "$closed/scripts/closed-bundle.mjs" "$work/bundle" --mechanism "$root/figure" --without-rig
grep -qx "closed $rev" "$work/bundle/CLOSED_BUNDLE" || fail "the bundle was not built from $rev"

# node_modules stays: the bundle has the public package's dependency fields byte for byte, so what is installed
# for one serves the other, and a running dev server keeps resolving them.
find "$root/figure" -mindepth 1 -maxdepth 1 ! -name .git ! -name node_modules -exec rm -rf {} +
cp -R "$work/bundle/." "$root/figure/"
echo "figure-closed: figure/ is the closed bundle ($(grep -E '^(mechanism|closed) ' "$root/figure/CLOSED_BUNDLE" | tr '\n' ' '))"
