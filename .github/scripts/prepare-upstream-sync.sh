#!/usr/bin/env bash
set -euo pipefail

release=$1
tag=$2
core_upstream=$3
bundles=$4
core=concord
base=$(git rev-parse HEAD)

resolve_conflicts() {
  local directory=$1 fork_revision=$2 upstream_revision=$3 path patch
  local common
  common=$(git -C "$directory" merge-base "$fork_revision" "$upstream_revision")
  while IFS= read -r path; do
    [[ -n "$path" ]] || continue
    if [[ "$directory" == . && "$path" == "$core" ]]; then
      continue
    fi
    patch=$(mktemp)
    git -C "$directory" diff --binary "$common" "$fork_revision" -- "$path" > "$patch"
    if git -C "$directory" cat-file -e "$upstream_revision:$path" 2>/dev/null; then
      git -C "$directory" checkout --theirs -- "$path"
      git -C "$directory" add -- "$path"
    else
      git -C "$directory" rm -f --ignore-unmatch -- "$path"
    fi
    if [[ -s "$patch" ]] && ! git -C "$directory" apply --3way --index "$patch"; then
      rm -f "$patch"
      echo "::error::Cannot reapply fork changes to upstream file $path. Manual adaptation is required."
      return 1
    fi
    rm -f "$patch"
  done < <(git -C "$directory" diff --name-only --diff-filter=U)
}

if git merge-base --is-ancestor "$release" "$base"; then
  echo "$tag is already in the fork."
  exit 0
fi

old_core=$(git rev-parse "$base:$core")
if ! released_core=$(git rev-parse --verify "$release:$core") ||
    [[ $(git ls-tree "$release" -- "$core") != "160000 commit "* ]]; then
  echo "::error::FlClash $tag does not pin a Concord submodule. Review the core layout before syncing."
  exit 1
fi
git submodule update --init -- "$core"

if ! git -c submodule.recurse=false merge --no-ff --no-commit "$release"; then
  git rev-parse --verify --quiet MERGE_HEAD >/dev/null
  resolve_conflicts . "$base" "$release"
fi

if [[ $(git config -f .gitmodules --get submodule.concord.path) != concord ||
      $(git config -f .gitmodules --get submodule.concord.url) != ../FlClash.git ||
      $(git config -f .gitmodules --get submodule.concord.branch) != macc-concord ]]; then
  echo "::error::FlClash $tag changed how the MACC core is tracked."
  exit 1
fi

git -C "$core" checkout --detach "$old_core"
if ! git -C "$core" merge-base --is-ancestor "$released_core" "$old_core" 2>/dev/null; then
  git -C "$core" fetch --no-tags "$core_upstream" "$released_core"
  if ! git -C "$core" merge --no-ff --no-commit "$released_core"; then
    git -C "$core" rev-parse --verify --quiet MERGE_HEAD >/dev/null
    resolve_conflicts "$core" "$old_core" "$released_core"
  fi
  if git -C "$core" rev-parse --verify --quiet MERGE_HEAD >/dev/null; then
    git -C "$core" commit -m "chore: merge FlClash $tag core"
  fi
fi
new_core=$(git -C "$core" rev-parse HEAD)
git -C "$core" merge-base --is-ancestor "$old_core" "$new_core"
git -C "$core" merge-base --is-ancestor "$released_core" "$new_core"
git add -- "$core"
git diff --cached --check "$release"
git commit -m "chore: sync upstream FlClash $tag"

mkdir -p "$bundles"
git bundle create "$bundles/application.bundle" HEAD "^$base"
if [[ $old_core != "$new_core" ]]; then
  git -C "$core" bundle create "$bundles/core.bundle" HEAD "^$old_core"
fi
