#!/bin/sh
# In place of `inflexa-r-recipes generate`: `--cran=<recipe>` gives the recipe `<recipe>` of the test.
set -eu
recipes=""
for arg; do
  case "$arg" in --cran=*) recipes="$recipes ${arg#--cran=}" ;; esac
done
while [ "$1" != --out ]; do shift; done
packages=""
for recipe in $recipes; do
  file="/recipes/$recipe/recipe.yaml"
  name="$(sed -n 's/^  name: //p' "$file")"
  version="$(sed -n 's/^  version: "\(.*\)"$/\1/p' "$file")"
  mkdir -p "$2/$name"
  cp "$file" "$2/$name/"
  # At most one requirement, the same one in `host` and `run`.
  needs="$(sed -n 's/^  host: \[\(..*\)\]$/"\1"/p' "$file")"
  packages="$packages${packages:+,}{\"name\":\"$name\",\"version\":\"$version\",\"kind\":\"noarch\",\"root\":\"cran\",\"requirements\":{\"host\":[$needs],\"run\":[$needs]},\"unmapped\":[]}"
done
[ "${GITHUB_TOKEN:-}" = canary ] || { echo "plan has no token" >&2; exit 1; }
printf '{"schema":1,"packages":[%s],"report":[]}\n' "$packages"
