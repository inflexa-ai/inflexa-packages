#!/usr/bin/env bash
# `scripts/project-install.sh` with real packages in the two images. Needs docker, jq, and the
# network. The images are the pinned ones with the binaries and the files of this commit.
#   scripts/project-install/test.sh --inflexa-pkg-bin <path> --inflexa-r-recipes-bin <path> \
#     [--base-lock <pixi.lock>] [case]...
# The case `seedmatchr` runs only by name. It needs a base with the Bioconductor packages of the
# catalog, thus give a lock whose channel has them.
set -euo pipefail
export LC_ALL=C

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
root="$(cd "${here}/../.." && pwd)"
readonly root
# shellcheck source=scripts/dag-ci/common.sh
source "${root}/scripts/dag-ci/common.sh"

readonly provisioner="inflexa-project-install:provisioner"
readonly hostile="inflexa-project-install:hostile"
readonly runtime="inflexa-project-install:runtime"
readonly seedmatchr="tacazares/SeedMatchR@2fc0c4fba31e7306377488ac8b4c81d6445df5e2"
# It has no vendored crates and no `Cargo.lock`, thus Cargo downloads the crates.
readonly hellorust="r-rust/hellorust@3cca22810a58c6bc92179085e98210fb147cf9e5"
readonly praise="rladies/praise@094469afaf033af00aeb46527970f1db22f4d49d"

pkg_bin=""
recipes_bin=""
base_lock="${here}/base/pixi.lock"
cases=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --inflexa-pkg-bin) pkg_bin="$2"; shift 2 ;;
    --inflexa-r-recipes-bin) recipes_bin="$2"; shift 2 ;;
    --base-lock) base_lock="$2"; shift 2 ;;
    -*) echo "unknown flag: $1" >&2; exit 2 ;;
    *) cases+=("$1"); shift ;;
  esac
done
[[ -x "${pkg_bin}" && -x "${recipes_bin}" ]] || { echo "pass the two binaries" >&2; exit 2; }
[[ ${#cases[@]} -gt 0 ]] || cases=(arguments packages rust geospatial strangers rebuild channel)

tmp="$(mktemp_dir)"
trap 'rm -rf -- "${tmp}"' EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

# recipe <folder> <name> <version> [<need> [<seen> [<run>]]]: a package that keeps the version of
# <seen> that its build saw. <seen> and <run> are <need> when they are absent.
recipe() {
  local need="${4:-}" seen="${5:-${4:-}}" run="${6:-${4:-}}"
  # `lock` refuses an archive with an empty `host`. This package of the base is small.
  local host="${need:+r-${need}}"
  host="${host:-_r-mutex}"
  mkdir -p "${tmp}/context/$1"
  cat >"${tmp}/context/$1/recipe.yaml" <<EOF
package:
  name: r-$2
  version: "$3"
build:
  noarch: generic
  script:
    content: |
      mkdir -p "\$PREFIX/share/$2"
      echo "$3" > "\$PREFIX/share/$2/version"
      ${seen:+cp \$PREFIX/share/${seen}/version \$PREFIX/share/$2/saw}
requirements:
  host: [${host}]
  run: [${run:+r-${run}}]
about:
  license: Apache-2.0
EOF
}

build_images() {
  mkdir "${tmp}/context"
  cp -- "${pkg_bin}" "${tmp}/context/inflexa-pkg"
  cp -- "${recipes_bin}" "${tmp}/context/inflexa-r-recipes"
  cp -R -- "${root}/r-lock.json" "${root}/check-exceptions.toml" "${here}/recipes" "${here}/fake-generate.sh" "${tmp}/context/"
  recipe recipes/zdep-old zdep 1.0
  recipe recipes/zdep-new zdep 1.1
  recipe recipes/x x 1.0 zdep
  recipe recipes/aother aother 1.0 x zdep
  recipe recipes/direct direct 1.0 zdep
  # The channel has `r-mid` in an older version than its recipe, and `r-zdep` in a newer version
  # than the project.
  recipe recipes/demo demo 1.0 headers zdep zdep
  recipe recipes/headers headers 2.0 mid
  recipe recipes/mid mid 2.0 "zdep >=1.1" zdep
  echo "headers mid zdep-new" >"${tmp}/context/recipes/demo/closure"
  recipe channel/headers headers 2.0 "" "" "mid, r-base"
  recipe channel/mid mid 1.0 "" "" "zdep, r-base"
  recipe channel/zdep zdep 1.1 "" "" base
  cat >"${tmp}/context/Dockerfile" <<EOF
FROM ${DEFAULT_RUNTIME_IMAGE} AS runtime
COPY --chmod=0755 inflexa-pkg /usr/local/bin/
COPY check-exceptions.toml /usr/local/share/inflexa/
FROM ${DEFAULT_PROVISIONER_IMAGE} AS provisioner
COPY --chmod=0755 inflexa-pkg inflexa-r-recipes /usr/local/bin/
COPY r-lock.json /usr/local/share/inflexa/
FROM provisioner AS channel
COPY channel /tmp/channel
RUN rattler-build build --no-config --recipe-dir /tmp/channel --output-dir /tmp/out && chmod -R a+rX /tmp/out
FROM provisioner AS hostile
COPY recipes /recipes
COPY --from=channel /tmp/out /channel
COPY --chmod=0755 fake-generate.sh /usr/local/bin/inflexa-r-recipes
EOF
  docker build --quiet --target runtime --tag "${runtime}" "${tmp}/context"
  docker build --quiet --target provisioner --tag "${provisioner}" "${tmp}/context"
  docker build --quiet --target hostile --tag "${hostile}" "${tmp}/context"
}

# The layout of the base image: `base.lock` and `pkg-cache/`.
build_base() {
  mkdir "${tmp}/base" "${tmp}/cache"
  cp -- "${base_lock}" "${tmp}/base/base.lock"
  docker run --rm --user "$(caller_uid_gid)" -e HOME=/tmp -v "${tmp}/base:/base" "${runtime}" bash -euo pipefail -c '
    # No environment has a package, thus `fetch` takes each archive of the lock.
    printf "version: 7\nplatforms:\n- name: %s\nenvironments:\n  default:\n    channels: []\n    packages: {}\npackages: []\n" "$1" > /tmp/empty.lock
    mkdir -p /tmp/archives/conda
    for env in default tools; do
      inflexa-pkg fetch --lock /base/base.lock --base-lock /tmp/empty.lock --env "${env}" --platform "$1" --out "/tmp/${env}"
      # `extract` finds an archive by its digest.
      for archive in "/tmp/${env}"/*; do
        format=conda
        [[ "${archive}" != *.tar.bz2 ]] || format=tar.bz2
        mv -- "${archive}" "/tmp/archives/conda/$(sha256sum "${archive}" | cut -d " " -f 1).${format}"
      done
    done
    inflexa-pkg extract --lock /base/base.lock --platform "$1" --env default --env tools --archives-dir /tmp/archives --out /base/pkg-cache
  ' bash "${platform}"
}

# install <name> <project> <request>...: `result.json` has the result, and `times.tsv` the seconds.
install() {
  local name="$1" project="$2" start rc=0
  shift 2
  start="${SECONDS}"
  mkdir -p "${tmp}/${project}"
  "${root}/scripts/project-install.sh" --json --project "${tmp}/${project}" --base "${tmp}/base" \
    --cache "${tmp}/cache" --provisioner-image "${image:-${provisioner}}" --runtime-image "${runtime}" \
    "$@" >"${tmp}/result.json" || rc=$?
  printf '%s\t%s\t%s\n' "${name}" "$((SECONDS - start))" "${rc}" | tee -a "${tmp}/times.tsv" >&2
  return "${rc}"
}

# use <generation> <env> <command>...: run a command in the environment of a generation, as a
# sandbox does, with no network.
use() {
  local generation="$1" env="$2" prefix=/opt/env lock=project.lock
  shift 2
  case "${env}" in
    default) ;;
    tools) prefix=/opt/tools ;;
    *) lock="envs/${env}.lock" ;;
  esac
  rm -rf -- "${tmp}/prefix"
  mkdir "${tmp}/prefix"
  docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges \
    --network none --read-only --tmpfs /tmp -e HOME=/tmp \
    -v "${tmp}/base:/base:ro" -v "${tmp}/${generation}:/gen:ro" -v "${tmp}/prefix:${prefix}" "${runtime}" \
    bash -euo pipefail -c '
      inflexa-pkg materialize --lock "/gen/$1" --env "$2" --prefix "$3" \
        --pkg-cache /base/pkg-cache --custom-pkgs "/gen/custom-pkgs/$2" >&2
      exec "${@:4}"
    ' bash "${lock}" "${env}" "${prefix}" "$@"
}

fingerprint() {
  (cd "${tmp}/$1" && find . -type f -print0 | sort -z | xargs -0 "${sha256[@]}")
}

generations() {
  (cd "${tmp}/$1" && find . -mindepth 1 -maxdepth 1 | sort | tr '\n' ' ')
}

case_arguments() {
  local script="${root}/scripts/project-install.sh" message dir="${tmp}/arguments"
  mkdir "${dir}"
  # refused <text> <argument>...
  refused() {
    local text="$1" rc=0
    shift
    message="$("${script}" --json "$@" --conda numpy 2>&1)" || rc=$?
    [[ "${rc}" -eq 2 && "${message}" == *"${text}"* ]] || fail "exit ${rc}, not 2 with '${text}': ${message}"
  }
  refused "is not a folder" --project "${dir}/absent" --base "${tmp}/base"
  refused "has no \`base.lock\`" --project "${dir}" --base "${dir}"
  refused "is not a file" --project "${dir}" --base "${tmp}/base" --config "${dir}/absent.toml"
  local flags
  for flags in --build "--env legacy"; do
    # shellcheck disable=SC2086 # A flag and its value.
    message="$("${script}" --project "${dir}" --base "${tmp}/base" ${flags} 2>&1)" &&
      fail "an install with no request succeeds: ${flags}"
    [[ "${message}" == usage:* ]] || fail "'${flags}' alone starts a container: ${message}"
  done
  [[ -z "$(ls -A "${dir}")" ]] || fail "a refused argument left: $(ls -A "${dir}")"
}

case_packages() {
  # `sodium` needs a system library that only its published recipe names correctly.
  install first project --build --cran dbscan --cran sodium --github "${praise}" --tool seqkit --pypi polars --conda 'numpy >=2.5'
  [[ "$(jq -c '[.outcome, .generation]' "${tmp}/result.json")" == '["activated",1]' ]] || fail "first: $(cat "${tmp}/result.json")"
  use project/gen-1 default Rscript --vanilla -e '
    r <- dbscan::dbscan(as.matrix(iris[, 1:4]), eps = 0.5, minPts = 5)
    key <- sodium::keygen()
    text <- as.raw(1:9)
    stopifnot(length(r$cluster) == 150L, max(r$cluster) == 2L, nzchar(praise::praise()),
      identical(sodium::data_decrypt(sodium::data_encrypt(text, key), key), text))'
  use project/gen-1 default python -c '
import numpy, polars
assert numpy.__version__ >= "2.5", numpy.__version__
assert polars.Series([1, 2, 3]).to_numpy().sum() == 6'
  [[ "$(use project/gen-1 tools seqkit version)" == seqkit* ]] || fail "seqkit does not start"

  mkdir "${tmp}/other"
  cp -R "${tmp}/project/gen-1" "${tmp}/other/"
  local first other base
  first="$(fingerprint project/gen-1)"
  other="$(fingerprint other)"
  base="$(fingerprint base)"
  # conda-forge has it, but not always in the version of CRAN of today. Thus no check of its source.
  install second project --cran jsonvalidate
  use project/gen-2 default Rscript --vanilla -e '
    v <- jsonvalidate::json_validator("{\"type\":\"object\",\"required\":[\"a\"]}", engine = "ajv")
    stopifnot(v("{\"a\":1}"), !v("{\"b\":1}"), requireNamespace("dbscan"))'
  local message
  if message="$(use project/gen-1 default Rscript --vanilla -e 'library(jsonvalidate)' 2>&1)"; then
    fail "the first generation has the package of the second install"
  fi
  [[ "${message}" == *"there is no package called"* ]] || fail "gen-1 does not start: ${message}"

  install legacy project --env legacy --conda 'pandas ==1.5.3'
  use project/gen-3 legacy python -c '
import pandas
assert pandas.__version__ == "1.5.3" and pandas.DataFrame({"a": [1, 2]}).a.sum() == 3'

  local before rc=0
  before="$(fingerprint project)"
  install refused project --conda 'pandas ==1.5.3' || rc=$?
  [[ "${rc}" -eq 3 ]] || fail "the impossible request exits ${rc}, not 3"
  [[ "$(jq -c '[.conflict.chain[].name] | sort' "${tmp}/result.json")" == '["numpy","pandas"]' ]] ||
    fail "the chain: $(cat "${tmp}/result.json")"
  [[ "$(fingerprint project)" == "${before}" && "$(generations project)" == "./gen-1 ./gen-2 ./gen-3 " ]] ||
    fail "the impossible request changed the project"
  [[ "$(fingerprint project/gen-1)" == "${first}" ]] || fail "a later install changed gen-1"
  [[ "$(fingerprint other)" == "${other}" ]] || fail "an install changed another project"
  [[ "$(fingerprint base)" == "${base}" ]] || fail "an install changed the base"
}

# `clarabel` has its crates in `vendor.tar.xz`, and Cargo links it with BLAS and LAPACK of `host`.
# The problem is the smallest x for which [x 1; 1 x] is positive semidefinite. It calls LAPACK.
case_rust() {
  install rust rust --build --cran clarabel --github "${hellorust}"
  use rust/gen-1 default Rscript --vanilla -e '
    solved <- clarabel::clarabel(A = matrix(c(-1, 0, -1)), b = c(0, sqrt(2), 0), q = 1, cones = list(s = 2L))
    stopifnot(abs(solved$x - 1) < 1e-6, is.character(hellorust::hello()))'
  if grep -E '/(rust|rust-std|rust_linux)-[^/]*[.]conda' "${tmp}/rust/gen-1/project.lock"; then
    fail "the project has the Rust compiler"
  fi
}

# Without the data of PROJ, `sf` loads and gives a distance in degrees with only a warning.
case_geospatial() {
  install geospatial geospatial --conda r-sf
  use geospatial/gen-1 default Rscript --vanilla -e '
    library(sf)
    points <- st_sfc(st_point(c(0, 0)), st_point(c(1, 0)), crs = 4326)
    distance <- st_distance(points)[1, 2]
    stopifnot(identical(st_crs(points)$input, "EPSG:4326"),
      identical(units::deparse_unit(distance), "m"), abs(as.numeric(distance) - 111195) < 1)'
}

case_seedmatchr() {
  install seedmatchr seed --github "${seedmatchr}"
  # `gt` reaches `V8` through `juicyjuice`.
  use seed/gen-1 default Rscript --vanilla -e '
    suppressPackageStartupMessages(library(SeedMatchR))
    guide <- "UUAUAGAGCAAGAACACUGUUUU"
    hit <- as.character(get_seed(guide, "mer7m8")$Target.Seq)
    utr <- Biostrings::DNAStringSet(c(a = paste0("ACGTACGT", hit, "GGGTTT"), b = "ACACACACACACACACACACACAC"))
    found <- SeedMatchR(seqs = utr, sequence = guide, seed.name = "mer7m8", res.format = "granges")
    stopifnot(length(found) == 1L, nchar(gt::as_raw_html(gt::gt(head(mtcars, 2)))) > 500)'
  install seedmatchr-second seed --cran jsonvalidate
  use seed/gen-2 default Rscript --vanilla -e '
    stopifnot(jsonvalidate::json_validator("{\"type\":\"object\"}", engine = "ajv")("{}"), requireNamespace("SeedMatchR"))'
}

case_strangers() {
  local image="${hostile}" rc=0
  GITHUB_TOKEN=canary install hostile strangers --cran hostile
  use strangers/gen-1 default cat /opt/env/share/hostile/report >"${tmp}/report"
  grep -qxE 'uid [1-9][0-9]* CapEff:0+' "${tmp}/report" || fail "the build has rights: $(cat "${tmp}/report")"
  [[ "$(wc -l <"${tmp}/report")" -eq 1 ]] || fail "the build left its container: $(cat "${tmp}/report")"

  GITHUB_TOKEN=canary install crash strangers --cran crash || rc=$?
  [[ "${rc}" -eq 1 && "$(jq -r .outcome "${tmp}/result.json")" == failed ]] || fail "crash exits ${rc}: $(cat "${tmp}/result.json")"
  jq -e '.failures | any(.target | contains("r-crash"))' "${tmp}/result.json" >/dev/null || fail "$(cat "${tmp}/result.json")"
  [[ "$(generations strangers)" == "./gen-1 " ]] || fail "a failed check left: $(generations strangers)"

  rc=0
  GITHUB_TOKEN=canary install litter strangers --cran litter || rc=$?
  [[ "${rc}" -eq 1 && "$(jq -r .error.message "${tmp}/result.json")" == *"not a regular file"* ]] ||
    fail "litter exits ${rc}: $(cat "${tmp}/result.json")"
  [[ "$(generations strangers)" == "./gen-1 " ]] || fail "a build left: $(generations strangers)"
}

# `aother` needs `zdep` only through `x`, which has no recipe in the second install, thus only `plan`
# knows that the new `zdep` comes first.
case_rebuild() {
  local image="${hostile}" saw
  GITHUB_TOKEN=canary install rebuild-first rebuild --cran zdep-old --cran x
  GITHUB_TOKEN=canary install rebuild-second rebuild --cran aother --cran direct --cran zdep-new
  saw="$(use rebuild/gen-2 default bash -c 'cd /opt/env/share && cat zdep/version direct/saw aother/saw x/saw' | tr '\n' ' ')"
  [[ "${saw}" == "1.1 1.1 1.1 1.0 " ]] || fail "the versions of zdep, and of zdep in direct, aother, and x: ${saw}"
}

# Only the solver knows that the build of `demo` can have the `r-zdep` of the project: the recipe of
# `r-mid` does not permit it, and the package of the channel does.
case_channel() {
  local image="${hostile}" saw
  cat >"${tmp}/channels.toml" <<EOF
[default]
conda_channels = ["file:///channel", "https://conda.anaconda.org/conda-forge"]
EOF
  GITHUB_TOKEN=canary install channel-first channel --cran zdep-old
  GITHUB_TOKEN=canary install channel-second channel --config "${tmp}/channels.toml" --cran demo
  saw="$(use channel/gen-2 default bash -c 'cd /opt/env/share && cat zdep/version demo/saw' | tr '\n' ' ')"
  [[ "${saw}" == "1.0 1.0 " ]] || fail "the versions of zdep, and of zdep in demo: ${saw}"
}

case "$(docker version --format '{{.Server.Arch}}')" in
  amd64) platform="linux-64" ;;
  arm64) platform="linux-aarch64" ;;
  *) fail "unknown architecture of the docker server" ;;
esac
sha256=(sha256sum)
command -v sha256sum >/dev/null || sha256=(shasum -a 256)

build_images
build_base
printf 'base\t%s\t0\n' "${SECONDS}" | tee -a "${tmp}/times.tsv" >&2
for name in "${cases[@]}"; do
  "case_${name}"
  echo "ok: ${name}"
done
echo "project-install: each case passed"
column -t "${tmp}/times.tsv"
