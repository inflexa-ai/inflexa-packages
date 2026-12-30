#!/bin/sh
# In place of `inflexa-r-recipes generate`: `--cran=<recipe>` gives the recipe `<recipe>` of the test,
# and the ones that its file `closure` names. A recipe with the file `published.yaml` has that text
# until `--repair=r-<recipe>=script`.
set -eu
recipes=""
repairs=" "
for arg; do
  case "$arg" in
    --cran=*) recipes="$recipes ${arg#--cran=}" ;;
    --repair=*) repairs="$repairs${arg#--repair=} " ;;
  esac
done
while [ "$1" != --out ]; do shift; done
out="$2"
packages=""
# add <recipe> <root> <request>
add() {
  file="/recipes/$1/recipe.yaml"
  name="$(sed -n 's/^  name: //p' "$file")"
  version="$(sed -n 's/^  version: "\(.*\)"$/\1/p' "$file")"
  mkdir -p "$out/$name"
  cp -R "/recipes/$1/." "$out/$name/"
  taken=""
  published=""
  if [ -f "/recipes/$1/published.yaml" ]; then
    case "$repairs" in
      *" $name=script "*) taken="\"$name=script\"" ;;
      *)
        published='"Makevars"'
        cp "/recipes/$1/published.yaml" "$out/$name/recipe.yaml"
        ;;
    esac
  fi
  case "$repairs" in
    *" $name=data:x "*) taken="$taken${taken:+,}\"$name=data:x\"" ;;
  esac
  # At most one requirement in `host`, and one in `run`.
  host="$(sed -n 's/^  host: \[\(..*\)\]$/"\1"/p' "$file")"
  run="$(sed -n 's/^  run: \[\(..*\)\]$/"\1"/p' "$file")"
  license="$(sed -n 's/^  license: //p' "$file")"
  packages="$packages${packages:+,}{\"name\":\"$name\",\"version\":\"$version\",\"kind\":\"noarch\",\"root\":$2,\"request\":$3,\"requirements\":{\"host\":[$host],\"run\":[$run]},\"unmapped\":[],\"libraries\":[],\"repairs\":[$taken],\"from_published\":[$published],\"license\":{\"stated\":\"$license\",\"files\":[]},\"source\":\"https://packages.test/$name\",\"unpacked\":null}"
}
for recipe in $recipes; do
  add "$recipe" '"cran"' "\"$recipe\""
  if [ -f "/recipes/$recipe/closure" ]; then
    for need in $(cat "/recipes/$recipe/closure"); do add "$need" null null; done
  fi
done
[ "${GITHUB_TOKEN:-}" = canary ] || { echo "plan has no token" >&2; exit 1; }
printf '{"schema":1,"packages":[%s],"libraries":[],"known":[],"reasons":{},"lost_names":[],"report":[]}\n' "$packages"
