#!/usr/bin/env bash
# `scripts/project-install.sh` with real packages in the two images. Needs docker, jq, and the
# network. The images are the pinned ones with the binaries and the files of this commit.
#   scripts/project-install/test.sh --inflexa-pkg-bin <path> --inflexa-r-recipes-bin <path> [--jobs <n>] [--part <i>/<n>] [case]...
# `--jobs` is the count of cases that run at the same time. The log of such a case comes at its end. It is
# for CI: with more than one job, Ctrl-C can leave cases that run.
# `--part 1/2` runs the first one of each two cases, and `--part 2/2` the others.
# With `--base`, `project-install.sh` takes its default images, and the base is a given
# directory with the layout of the base image. `scripts/acceptance/run.sh` runs these cases:
#   scripts/project-install/test.sh --base <dir> --channel <url> --times <file> <case>...
set -euo pipefail
export LC_ALL=C

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
root="$(cd "${here}/../.." && pwd)"
readonly root
# shellcheck source=scripts/dag-ci/common.sh
source "${root}/scripts/dag-ci/common.sh"
# shellcheck source=scripts/project-install/images.sh
source "${here}/images.sh"

readonly hostile="inflexa-project-install:hostile"
readonly without_layer="inflexa-project-install:without-layer"
readonly forges="inflexa-project-install:forges"
readonly seedmatchr="tacazares/SeedMatchR@2fc0c4fba31e7306377488ac8b4c81d6445df5e2"
# It has no vendored crates and no `Cargo.lock`, thus Cargo downloads the crates.
readonly hellorust="r-rust/hellorust@3cca22810a58c6bc92179085e98210fb147cf9e5"
readonly testthat="r-lib/testthat@8c88dba2a89883c29509278c277057cdad2a50c8"
readonly praise="rladies/praise@094469afaf033af00aeb46527970f1db22f4d49d"

pkg_bin=""
recipes_bin=""
given_base=""
channel=""
times=""
jobs=1
part="1/1"
cases=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --inflexa-pkg-bin) pkg_bin="$2"; shift 2 ;;
    --inflexa-r-recipes-bin) recipes_bin="$2"; shift 2 ;;
    --base) given_base="$2"; shift 2 ;;
    --channel) channel="$2"; shift 2 ;;
    --times) times="$2"; shift 2 ;;
    --jobs) jobs="$2"; shift 2 ;;
    --part) part="$2"; shift 2 ;;
    -*) echo "unknown flag: $1" >&2; exit 2 ;;
    *) cases+=("$1"); shift ;;
  esac
done
if [[ -n "${given_base}" ]]; then
  [[ -n "${channel}" && ${#cases[@]} -gt 0 ]] || { echo "pass the channel and the cases" >&2; exit 2; }
  readonly provisioner="${PROJECT_PROVISIONER_IMAGE}" runtime="${PROJECT_RUNTIME_IMAGE}"
else
  [[ -x "${pkg_bin}" && -x "${recipes_bin}" ]] || { echo "pass the two binaries" >&2; exit 2; }
  readonly provisioner="inflexa-project-install:provisioner" runtime="inflexa-project-install:runtime"
fi
[[ "${jobs}" =~ ^[1-9][0-9]*$ ]] || { echo "\`--jobs ${jobs}\` is not a count" >&2; exit 2; }
# The longest ones are first, because the run is as long as its last case.
[[ ${#cases[@]} -gt 0 ]] || cases=(packages remove fork data rust licenses repair strangers geospatial channel rebuild arguments jobs ready)
[[ -z "$(printf '%s\n' "${cases[@]}" | sort | uniq -d)" ]] || { echo "a case is there two times: ${cases[*]}" >&2; exit 2; }
[[ "${part}" =~ ^([1-9][0-9]*)/([1-9][0-9]*)$ && "${BASH_REMATCH[1]}" -le "${BASH_REMATCH[2]}" ]] ||
  { echo "\`--part ${part}\` is not a part" >&2; exit 2; }
all=("${cases[@]}")
cases=()
for ((i = BASH_REMATCH[1] - 1; i < ${#all[@]}; i += BASH_REMATCH[2])); do
  cases+=("${all[i]}")
done
[[ ${#cases[@]} -gt 0 ]] || { echo "\`--part ${part}\` has no case" >&2; exit 2; }
echo "cases: ${cases[*]}"

tmp="$(mktemp_dir)"
trap 'rm -rf -- "${tmp}"' EXIT
base="${tmp}/base"
readonly cache="${tmp}/cache"
times="${times:-${tmp}/times.tsv}"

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
  # The message of a release that does not have the step.
  cat >"${tmp}/context/without-layer.sh" <<'EOF'
#!/bin/sh
[ "$2" = layer ] || exec real "$@"
printf "error: unrecognized subcommand 'layer'\n\nUsage: inflexa-pkg install <COMMAND>\n" >&2
exit 2
EOF
  # A result that a build script writes in place of the one of the step.
  cat >"${tmp}/context/forges.sh" <<'EOF'
#!/bin/sh
[ "$2" = build ] || exec real "$@"
echo '{"schema":1,"outcome":"not-built","failures":[{"package":"r-old","version":"1.0","cause":{"kind":"compiler","name":null},"builds":1}],"candidates":["r-old=script"],"repair":"r-old=script","repairs":[],"message":"forged"}'
exit 7
EOF
  recipe recipes/old old 1.0
  sed 's/^      mkdir -p.*/      echo "old.c:1:1: error: an old file" >\&2; exit 1/' \
    "${tmp}/context/recipes/old/recipe.yaml" >"${tmp}/context/recipes/old/published.yaml"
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
FROM ${PROJECT_RUNTIME_IMAGE} AS runtime
COPY --chmod=0755 inflexa-pkg /usr/local/bin/
COPY check-exceptions.toml /usr/local/share/inflexa/
FROM ${PROJECT_PROVISIONER_IMAGE} AS provisioner
COPY --chmod=0755 inflexa-pkg inflexa-r-recipes /usr/local/bin/
COPY r-lock.json /usr/local/share/inflexa/
FROM provisioner AS channel
COPY channel /tmp/channel
RUN rattler-build build --no-config --recipe-dir /tmp/channel --output-dir /tmp/out && chmod -R a+rX /tmp/out
FROM provisioner AS hostile
COPY recipes /recipes
COPY --from=channel /tmp/out /channel
COPY --chmod=0755 fake-generate.sh /usr/local/bin/inflexa-r-recipes
FROM hostile AS forges
COPY --chmod=0755 inflexa-pkg /usr/local/bin/real
COPY --chmod=0755 forges.sh /usr/local/bin/inflexa-pkg
FROM runtime AS without-layer
COPY --chmod=0755 inflexa-pkg /usr/local/bin/real
COPY --chmod=0755 without-layer.sh /usr/local/bin/inflexa-pkg
EOF
  docker build --quiet --target runtime --tag "${runtime}" "${tmp}/context"
  docker build --quiet --target provisioner --tag "${provisioner}" "${tmp}/context"
  docker build --quiet --target hostile --tag "${hostile}" "${tmp}/context"
  docker build --quiet --target forges --tag "${forges}" "${tmp}/context"
  docker build --quiet --target without-layer --tag "${without_layer}" "${tmp}/context"
}

# The layout of the base image.
build_base() {
  mkdir "${base}"
  cp -- "${here}/base/pixi.lock" "${base}/base.lock"
  "${here}/unpack-base.sh" "${runtime}" "${platform}" "${base}"
}

# record <name> <start> <exit code>
record() {
  printf '%s\t%s\t%s\n' "$1" "$((SECONDS - $2))" "$3" | tee -a "${times}" >&2
}

# install <name> <project> <request>...: `result.json` has the result, `install.log` the messages, and
# `times.tsv` the seconds.
install() {
  local name="$1" project="$2" start rc=0 images=()
  shift 2
  [[ -n "${given_base}" ]] || images=(--provisioner-image "${image:-${provisioner}}" --runtime-image "${runtime_image:-${runtime}}")
  start="${SECONDS}"
  mkdir -p "${tmp}/${project}"
  "${root}/scripts/project-install.sh" --json --project "${tmp}/${project}" --base "${base}" \
    --cache "${cache}" ${images[@]+"${images[@]}"} \
    ${channel_config[@]+"${channel_config[@]}"} "$@" 2>&1 >"${tmp}/result.json" |
    tee "${tmp}/install.log" >&2 || rc=$?
  record "${name}" "${start}" "${rc}"
  return "${rc}"
}

# The claims of a person for each question of `result.json`.
attest() {
  jq '{schema: 1, attestations: [.packages[] | {ecosystem, name, license_sha256,
    claim: "license-permits-use", person: "test-person", date: "2026-12-29"}]}' "${tmp}/result.json" >"${tmp}/claims.json"
}

# solve_catalog <name> <project.toml>: solve a project on `pixi.lock`, which has the PyPI packages
# that a base from the channel does not have.
solve_catalog() {
  local rc=0 start="${SECONDS}"
  docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges \
    --read-only --tmpfs /tmp -e HOME=/tmp -v "${cache}:/cache" \
    -v "${root}/pixi.lock:/base.lock:ro" -v "$2:/project.toml:ro" "${provisioner}" \
    inflexa-pkg solve --json --base-lock /base.lock --project /project.toml --platform "${platform}" \
    --cache-dir /cache --output /tmp/project.lock >"${tmp}/result.json" || rc=$?
  record "$1" "${start}" "${rc}"
  [[ "${rc}" -eq 0 ]] || fail "$1 exits ${rc}: $(cat "${tmp}/result.json")"
}

# use <generation> <env> <command>...: run a command in the environment of a generation, as a
# sandbox does, with no network. `default+tools` gives the two environments of a session.
use() {
  local generation="$1" envs="${2//+/ }" lock=project.lock rc=0
  shift 2
  [[ "${envs}" =~ ^(default|tools|default tools)$ ]] || lock="envs/${envs}.lock"
  mkdir -p "${tmp}/prefix/env" "${tmp}/prefix/tools"
  docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges \
    --network none --read-only --tmpfs /tmp -e HOME=/tmp \
    -v "${base}:/base:ro" -v "${tmp}/${generation}:/gen:ro" \
    -v "${tmp}/prefix/env:/opt/env" -v "${tmp}/prefix/tools:/opt/tools" "${runtime}" \
    bash -euo pipefail -c '
      for env in $2; do
        prefix=/opt/env
        [[ "${env}" != tools ]] || prefix=/opt/tools
        inflexa-pkg materialize --lock "/gen/$1" --env "${env}" --prefix "${prefix}" \
          --pkg-cache /base/pkg-cache --custom-pkgs "/gen/custom-pkgs/${env}" >&2
      done
      exec "${@:3}"
    ' bash "${lock}" "${envs}" "$@" || rc=$?
  rm -rf -- "${tmp}/prefix"
  return "${rc}"
}

# decided_by <text>: the check that decided the last install. An empty text is the one on the ready base,
# and else it is a part of the one line that gives the reason for the complete environment.
decided_by() {
  local lines
  # The base of an acceptance run has other packages, thus other lines give the reason.
  [[ -z "${given_base}" ]] || return 0
  lines="$(grep "makes the complete environment" "${tmp}/install.log" || :)"
  if [[ -z "$1" ]]; then
    ! grep -qx "project-install: check" "${tmp}/install.log" || fail "the check is not on the ready base: ${lines}"
  else
    [[ "$(wc -l <<<"${lines}")" -eq 1 && "${lines}" == *"$1"* ]] || fail "not one line with '$1': ${lines}"
  fi
}

# same_environment <generation> <env> <folder of /opt>: the layer on the ready environment has the files
# of the complete environment.
same_environment() {
  local dirs="${tmp}/same" at="/opt/$3" with run base_flag
  mkdir "${dirs}" "${dirs}/complete" "${dirs}/layer"
  run=(docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges
    --network none --read-only --tmpfs /tmp -e HOME=/tmp -v "${base}:/base:ro" -v "${tmp}/$1:/gen:ro")
  for with in complete layer; do
    base_flag=()
    [[ "${with}" == complete ]] || base_flag=(--base /base)
    "${run[@]}" -v "${dirs}/${with}:${at}" "${runtime}" inflexa-pkg materialize --json --lock /gen/project.lock \
      --env "$2" --prefix "${at}" --pkg-cache /base/pkg-cache --custom-pkgs "/gen/custom-pkgs/$2" \
      ${base_flag[@]+"${base_flag[@]}"} >"${dirs}/${with}.json"
  done
  [[ "$(jq -c .layer "${dirs}/complete.json" "${dirs}/layer.json" | tr '\n' ' ')" == "false true " ]] ||
    fail "no layer: $(cat "${dirs}/layer.json")"
  # `diff` reads the target of a link. The records name the way of the link, thus they differ.
  "${run[@]}" -v "${dirs}/complete:/complete:ro" --mount "type=volume,target=${at},volume-driver=local,volume-opt=type=overlay,volume-opt=device=overlay,volume-opt=o=lowerdir=${dirs}/layer:${base}/base-$3" \
    "${runtime}" diff -r --brief --exclude=conda-meta /complete "${at}" || fail "the two environments differ: $1 $2"
  chmod -R u+rwX "${dirs}"
  rm -rf -- "${dirs}"
}

# host_archive <generation> <package> <need>: the archive of <need> that the build of <package> got.
host_archive() {
  docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges \
    --network none --read-only --tmpfs /tmp -e HOME=/tmp \
    -v "${tmp}/$1/custom-pkgs/default:/packages:ro" "${provisioner}" bash -euo pipefail -c '
      rattler-build package extract --no-config --dest /tmp/package "/packages/$1"-[0-9]*.conda >&2
      grep -oE "/$2-[0-9][^/ ]*[.]conda" /tmp/package/info/recipe/rendered_recipe.yaml | sort -u | tr -d /
    ' bash "$2" "$3"
}

# fingerprint <folder>: a folder of the case, or an absolute path.
fingerprint() {
  (cd "${tmp}" && cd "$1" && find . -type f -print0 | sort -z | xargs -0 "${sha256[@]}")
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
  refused "is not a folder" --project "${dir}/absent" --base "${base}"
  refused "has no \`base.lock\`" --project "${dir}" --base "${dir}"
  refused "is not a file" --project "${dir}" --base "${base}" --config "${dir}/absent.toml"
  refused "is not a file" --project "${dir}" --base "${base}" --attestations "${dir}/absent.json"
  local data
  for data in "demo=code()" r-demo r-demo= "r-=code()"; do
    refused "\`--data ${data}\` is not \`r-<name>=<R code>\`" --project "${dir}" --base "${base}" --data "${data}"
  done
  local flags
  for flags in --build "--env legacy"; do
    # shellcheck disable=SC2086 # A flag and its value.
    message="$("${script}" --project "${dir}" --base "${base}" ${flags} 2>&1)" &&
      fail "an install with no request succeeds: ${flags}"
    [[ "${message}" == usage:* ]] || fail "'${flags}' alone starts a container: ${message}"
  done
  [[ -z "$(ls -A "${dir}")" ]] || fail "a refused argument left: $(ls -A "${dir}")"
}

case_packages() {
  # `sodium` needs a system library that only its published recipe names correctly.
  install first project --build --cran dbscan --cran sodium --github "${praise}" --tool seqkit --tool picard --pypi polars --conda 'numpy >=2.5'
  [[ "$(jq -c '[.outcome, .generation]' "${tmp}/result.json")" == '["activated",1]' ]] || fail "first: $(cat "${tmp}/result.json")"
  # The base of the acceptance run can have this version already.
  [[ -n "${given_base}" ]] ||
    jq -e 'any(.changed[]; .environment == "default" and .from.name == "numpy")' "${tmp}/result.json" >/dev/null ||
    fail "first does not name the move of numpy: $(jq -c .changed "${tmp}/result.json")"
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
  # `picard` makes its plot with `Rscript`, and `tools` has none.
  use project/gen-1 default+tools bash -euo pipefail -c '
    [[ ! -e /opt/tools/bin/Rscript ]]
    cd /tmp
    bases="$(printf "A%.0s" {1..50})"
    printf "@HD\tVN:1.6\n@SQ\tSN:c1\tLN:99999\n" >in.sam
    for i in {1..200}; do
      start=$((i * 100)) size=$((i + 200))
      mate=$((start + size - 50))
      printf "r%d\t99\tc1\t%d\t60\t50M\t=\t%d\t%d\t%s\t%s\n" "${i}" "${start}" "${mate}" "${size}" "${bases}" "${bases}"
      printf "r%d\t147\tc1\t%d\t60\t50M\t=\t%d\t-%d\t%s\t%s\n" "${i}" "${mate}" "${start}" "${size}" "${bases}" "${bases}"
    done >>in.sam
    picard CollectInsertSizeMetrics INPUT=in.sam ASSUME_SORTED=true OUTPUT=out.txt HISTOGRAM_FILE=out.pdf >&2
    version="$(Rscript --vanilla -e "cat(as.character(getRversion()))")"
    grep -aqF "Producer (R ${version})" out.pdf'

  mkdir "${tmp}/other"
  cp -R "${tmp}/project/gen-1" "${tmp}/other/"
  local first other base_files
  first="$(fingerprint project/gen-1)"
  other="$(fingerprint other)"
  # The full catalog is too large for this, and each step has it read-only.
  [[ -n "${given_base}" ]] || base_files="$(fingerprint "${base}")"
  # `tools` has a layer in the first install, and the check makes `default` beside it.
  decided_by ""
  # conda-forge has it, but not always in the version of CRAN of today. Thus no check of its source.
  install second project --cran jsonvalidate
  # The project has another `numpy` than the base of this test.
  decided_by ""
  [[ -n "${given_base}" ]] || same_environment project/gen-2 default env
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
  [[ -n "${given_base}" || "$(fingerprint "${base}")" == "${base_files}" ]] || fail "an install changed the base"
}

case_remove() {
  local first message rc=0 of_base numpy
  install remove-first remove --build --cran dbscan --conda polars --conda 'numpy >=2.5'
  first="$(fingerprint remove/gen-1)"

  install remove-nothing remove --remove Rcpp || rc=$?
  message="$(jq -r .error.message "${tmp}/result.json")"
  [[ "${rc}" -eq 2 && "${message}" == *"--conda 'numpy >=2.5'"* && "$(generations remove)" == "./gen-1 " ]] ||
    fail "a name that is no request exits ${rc}: ${message}"

  install remove-replace remove --remove r-dbscan --remove polars --pypi polars
  [[ -z "$(find "${tmp}/remove/gen-2/custom-pkgs/default" -name 'r-dbscan-*' -o -name 'polars-*.conda')" ]] ||
    fail "an archive stays: $(ls "${tmp}/remove/gen-2/custom-pkgs/default")"
  jq -e '[.removed[] | [.name, .package.section]] == [["polars", "pypi"], ["r-dbscan", null]]' "${tmp}/result.json" >/dev/null ||
    fail "the result: $(cat "${tmp}/result.json")"
  use remove/gen-2 default python -c 'import polars; assert polars.Series([1, 2, 3]).sum() == 6'
  [[ "$(fingerprint remove/gen-1)" == "${first}" ]] || fail "a removal changed gen-1"

  of_base="$(jq -r .version "${base}"/pkg-cache/numpy-[0-9]*/info/index.json)"
  install remove-numpy remove --remove numpy
  numpy="$(use remove/gen-3 default python -c 'import numpy; print(numpy.__version__)')"
  [[ -n "${of_base}" && "${numpy}" == "${of_base}" ]] || fail "numpy of the base does not come back: ${numpy}"

  # `outliertree` has `Rcereal` only in `LinkingTo`, and conda-forge does not have it.
  install remove-headers remove --cran Rcereal
  install remove-host remove --remove r-rcereal --cran outliertree
  [[ -z "$(find "${tmp}/remove/gen-5/custom-pkgs/default" -name 'r-rcereal-*')" ]] || fail "r-rcereal stays"
  use remove/gen-5 default Rscript --vanilla -e '
    library(outliertree)
    set.seed(1)
    data <- data.frame(size = c(rnorm(200), 90), kind = "a")
    model <- outlier.tree(data, outliers_print = FALSE, save_outliers = TRUE, nthreads = 1)
    found <- vapply(model$outliers_data, function(row) !is.na(row$outlier_score), logical(1))
    stopifnot(identical(unname(which(found)), 201L))'
}

# `catsim` has `testthat` only in `LinkingTo`, and conda-forge has `r-testthat`. Its build must not
# get the fork that the same install removes.
case_fork() {
  local got
  install remove-fork fork --github "${testthat}"
  install remove-fork-host fork --remove r-testthat --cran catsim
  got="$(host_archive fork/gen-2 r-catsim r-testthat)"
  [[ -n "${got}" && ! -e "${tmp}/fork/gen-1/custom-pkgs/default/${got}" ]] || fail "the build of r-catsim got '${got}'"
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
# uses_sf <generation>
uses_sf() {
  use "$1" default Rscript --vanilla -e '
    library(sf)
    points <- st_sfc(st_point(c(0, 0)), st_point(c(1, 0)), crs = 4326)
    distance <- st_distance(points)[1, 2]
    stopifnot(identical(st_crs(points)$input, "EPSG:4326"),
      identical(units::deparse_unit(distance), "m"), abs(as.numeric(distance) - 111195) < 1)'
}

case_geospatial() {
  install geospatial geospatial --conda r-sf
  uses_sf geospatial/gen-1
}

# `r-sf` of conda-forge can need older libraries than the complete base has. The install then builds `sf`.
# In CI, `geospatial` has the small base, thus this case runs only with `--base`.
case_sf() {
  install sf sf --cran sf
  uses_sf sf/gen-1
}

# The base needs the Bioconductor packages of the catalog, thus this case runs only with `--base`.
case_seedmatchr() {
  install seedmatchr seed --build --github "${seedmatchr}"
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

# The compiled packages of the base must work with the other version.
case_numpy() {
  local version
  version="$(jq -r 'select(.name == "numpy").version' "${base}"/base-env/conda-meta/numpy-*.json)"
  [[ -n "${version}" ]] || fail "the base has no numpy"
  install numpy numpy --pypi polars --conda "numpy !=${version}"
  use numpy/gen-1 default python -c '
import sys, numpy, pandas, polars, scipy.linalg, statsmodels.api as sm
assert numpy.__version__ != sys.argv[1], numpy.__version__
x = polars.DataFrame({"a": [1.0, 2.0, 3.0, 5.0]})["a"].to_numpy()
assert pandas.Series(x).rolling(2).sum().iloc[-1] == 8
assert numpy.allclose(scipy.linalg.solve([[2.0, 0.0], [0.0, 4.0]], [2.0, 4.0]), 1)
assert numpy.allclose(sm.OLS(2 * x + 1, sm.add_constant(x)).fit().params, [1, 2])' "${version}"
}

# The request of the offline solver test, thus the two tests cannot differ.
case_scanpy() {
  local requests=() name specifier
  while IFS='=' read -r name specifier; do
    specifier="$(tr -d ' "*' <<<"${specifier}")"
    requests+=(--pypi "${name% }${specifier}")
  done < <(grep ' = ' "${root}/crates/inflexa-pkg/tests/fixtures/pypi-scanpy-numpy/project.toml")
  [[ ${#requests[@]} -gt 0 ]] || fail "the fixture has no request"
  install scanpy scanpy "${requests[@]}"
  use scanpy/gen-1 default python -c '
import anndata, numpy, pandas, scanpy
assert anndata.__version__ == "0.13.2", anndata.__version__
counts = numpy.random.default_rng(0).poisson(5, (60, 40)).astype("float32")
data = anndata.AnnData(counts, obs=pandas.DataFrame(index=[f"cell{i}" for i in range(60)]))
scanpy.pp.normalize_total(data)
scanpy.pp.log1p(data)
scanpy.pp.pca(data, n_comps=5)
assert data.obsm["X_pca"].shape == (60, 5) and numpy.isfinite(data.obsm["X_pca"]).all()'
}

# No version of `pydantic-settings` works with `pydantic` 1.
case_drop() {
  printf '[pypi-dependencies]\npydantic = "<2"\n' >"${tmp}/drop.toml"
  solve_catalog drop "${tmp}/drop.toml"
  jq -e '.dropped[] | select(.name == "pydantic-settings")
    | (.reason | contains("pydantic<2")) and .needed_by == [{name: "pydantic", specifier: "<2", source: "project"}]' \
    "${tmp}/result.json" >/dev/null || fail "$(jq -c .dropped "${tmp}/result.json")"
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
  decided_by "exits 1"
  [[ "$(grep -cF "[cli] bin/crash" "${tmp}/install.log")" -eq 1 ]] || fail "not one failure: $(cat "${tmp}/install.log")"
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

# The rules of `jobs` and `jobs-r` end only when `CPU_COUNT` of them run at the same time, and the ones
# of `order` pass only one after the other.
case_jobs() {
  local image="${hostile}" log="${tmp}/limits.log" again
  CPU_COUNT=3 GITHUB_TOKEN=canary install jobs jobs --cran jobs --cran jobs-r --cran order
  use jobs/gen-1 default Rscript --vanilla -e 'stopifnot(jobsr::answer() == 42)'
  again="$(grep "runs again with one job" "${tmp}/install.log")" || fail "no second build: $(cat "${tmp}/install.log")"
  [[ "$(wc -l <<<"${again}")" -eq 1 && "${again}" == *"\`r-order\` failed with 3 jobs"* ]] || fail "another second build: ${again}"

  mkdir -p "${tmp}/limits/in/recipes" "${tmp}/limits/out"
  cp -R "${here}/recipes/jobs" "${tmp}/limits/in/recipes/r-jobs"
  jq -n --arg platform "${platform}" '{
    platform: $platform,
    recipes: [{name: "r-jobs", channels: [], facts: {version: "1.0", noarch: true, libraries: [], from_published: [], packages: []}}],
    channels: ["https://conda.anaconda.org/conda-forge"],
    knowledge: {libraries: [], known: [], project: [], repairs: [], stored: [], failures: []}
  }' >"${tmp}/limits/in/build.json"
  # limited <jobs> <docker argument>...
  limited() {
    local jobs="$1"
    shift
    docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges --read-only \
      -e HOME=/tmp -v /tmp "$@" -v "${tmp}/limits/in:/in:ro" -v "${tmp}/limits/out:/out" "${provisioner}" \
      inflexa-pkg install build --in /in --out /out >"${log}" 2>&1 || fail "the build with $*: $(cat "${log}")"
    ! grep "runs again" "${log}" || fail "the first build with $* fails"
    grep -qE "(^|[^+] )jobs: ${jobs}\$" "${log}" || fail "not ${jobs} jobs with $*: $(cat "${log}")"
  }
  # The limit counts only when the machine has more free memory.
  if [[ "$(docker run --rm "${provisioner}" awk '/^MemAvailable/ {print $2}' /proc/meminfo)" -ge $((7 << 20)) ]]; then
    limited 2 --cpus 2 --memory 7g
  else
    echo "skipped: a build with 7 GiB, because the machine has less free memory" >&2
  fi
  limited 1 --cpus 2 --memory 6g
}

# `old` builds only without the file of its published recipe.
case_repair() {
  local image="${hostile}" rc=0
  # rounds <count>: the builds of the last install.
  rounds() {
    [[ "$(grep -cxF "project-install: build" "${tmp}/install.log")" -eq "$1" ]] || fail "not $1 rounds: $(cat "${tmp}/install.log")"
  }
  GITHUB_TOKEN=canary install repair-first repair --cran old
  rounds 2
  jq -e '.outcome == "activated" and .repairs == ["r-old=script"]' "${tmp}/result.json" >/dev/null || fail "$(cat "${tmp}/result.json")"
  grep -qxF 'repairs = ["r-old=script"]' "${tmp}/repair/gen-1/project.toml" || fail "$(cat "${tmp}/repair/gen-1/project.toml")"
  GITHUB_TOKEN=canary install repair-second repair --cran old
  rounds 1
  jq -e '.repairs == ["r-old=script"]' "${tmp}/result.json" >/dev/null || fail "$(cat "${tmp}/result.json")"

  # The second round takes the code of the caller again. The recipe does not run it, thus the check refuses it.
  local code
  for code in "--data r-old=x" "--repair r-old=data:x"; do
    # shellcheck disable=SC2086 # A flag and its value.
    ! GITHUB_TOKEN=canary install repair-stop repair-data --cran old ${code} || fail "no question: $(cat "${tmp}/result.json")"
    attest
    # shellcheck disable=SC2086
    ! GITHUB_TOKEN=canary install repair-data repair-data --cran old ${code} --attestations "${tmp}/claims.json" ||
      fail "the second round lost the code of '${code}': $(cat "${tmp}/result.json")"
    rounds 2
    grep -q "its archive has no data" "${tmp}/install.log" || fail "$(cat "${tmp}/install.log")"
  done

  # Its result of `build` asks for a repair each time.
  image="${forges}"
  GITHUB_TOKEN=canary install repair-forged forged --cran old || rc=$?
  [[ "${rc}" -eq 1 ]] || fail "a forged result exits ${rc}"
  rounds 3
  [[ -z "$(ls -A "${tmp}/forged")" ]] || fail "a forged result left: $(ls -A "${tmp}/forged")"
}

# The code of `--data` writes a file one time, and each session has it.
case_data() {
  local dir="${tmp}/get-data" rc=0
  # get <exit code> <last line of the output> <docker argument>... -- <code>...: the end of a build, with
  # `sh` in place of R. `data` has the files of the home folder.
  get() {
    local expected="$1" line="$2" args=() rc=0 count=0 last
    shift 2
    while [[ "$1" != -- ]]; do args+=("$1"); shift; done
    shift
    rm -rf -- "${dir}"
    mkdir -p "${dir}/recipe/inflexa-data" "${dir}/bin" "${dir}/prefix/share/inflexa/home"
    cp -- "${root}/crates/inflexa-r-recipes/src/data/get.sh" "${dir}/recipe/inflexa-data/"
    printf '#!/bin/sh\nexec sh "$2"\n' >"${dir}/bin/Rscript"
    chmod +x "${dir}/bin/Rscript"
    echo "of the host" >"${dir}/prefix/share/inflexa/home/host"
    for code; do
      printf '%s' "${code}" >"${dir}/recipe/inflexa-data/000${count}.R"
      count=$((count + 1))
    done
    docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges --network none \
      --read-only --tmpfs /tmp -e PREFIX=/data/prefix -e RECIPE_DIR=/data/recipe ${args[@]+"${args[@]}"} -v "${dir}:/data" \
      "${provisioner}" bash -c 'PATH="/data/bin:${PATH}" exec bash "${RECIPE_DIR}/inflexa-data/get.sh"' >"${dir}/log" 2>&1 || rc=$?
    last="$(tail -n 1 "${dir}/log")"
    [[ "${rc}" -eq "${expected}" && "${last}" == "${line}" ]] || fail "exit ${rc}, not ${expected} with '${line}': $(cat "${dir}/log")"
  }
  get 1 "inflexa-data: error" -- 'echo 1 >~/first' 'echo "no network" >&2; exit 3'
  get 1 "inflexa-data: no file" -- 'mkdir ~/folder; echo 2 >~/host'
  # Bash takes the start of its clock from the environment.
  get 1 "inflexa-data: time" -e SECONDS=1799 -- 'echo 1 >~/first; sleep 20; echo 2 >~/late'
  [[ ! -e "${dir}/prefix/share/inflexa/home/late" ]] || fail "the code runs after its limit"
  get 1 "inflexa-data: time" -e SECONDS=1797 -- 'echo 1 >~/first; sleep 3' 'echo 2 >~/second'
  get 1 "inflexa-data: size" -- 'truncate -s 1G ~/first' 'echo 2 >~/second'
  # The copy of a session has the bytes of each link.
  get 1 "inflexa-data: size" -- 'truncate -s 600M ~/first; ln ~/first ~/second'
  get 0 "" -- 'truncate -s 1G ~/.first'
  get 0 "" -e XDG_CACHE_HOME=/tmp/other -e R_USER_DATA_DIR=/tmp/other -- \
    'mkdir -p "${XDG_CACHE_HOME:-$HOME/.cache}/a b" "${R_USER_DATA_DIR:-$HOME/data}"; echo 1 >"$HOME/.cache/a b/first"' 'cat ~/.cache/*/first >~/data/second'
  [[ "$(cat "${dir}/prefix/share/inflexa/home/data/second")" == 1 ]] || fail "the second code does not see the file of the first one"

  # The first line has characters that a shell and `rattler-build` change in a text of a recipe.
  local packages code
  code="$(cat <<'EOF'
stopifnot(nchar("$HOME `id` it's") == 15)
file <- "~/.cache/praise/license"
if (!file.exists(file)) {
  dir.create(dirname(file), recursive = TRUE)
  download.file("https://cran.r-project.org/web/licenses/MIT", file)
}
EOF
  )"
  packages=(--cran praise --data "r-praise=${code}")
  install data-stop data "${packages[@]}" || rc=$?
  [[ "${rc}" -eq 6 && -z "$(ls -A "${tmp}/data")" ]] || fail "exit ${rc}, not 6: $(ls -A "${tmp}/data")"
  ! grep -qx "project-install: build" "${tmp}/install.log" || fail "a build starts before the stop"
  attest
  install data-first data "${packages[@]}" --attestations "${tmp}/claims.json"
  jq -e --arg repair "r-praise=data:${code}" '.repairs == [$repair] and .gets_data == [] and
    (.data | length == 1 and .[0].package == "r-praise" and .[0].files == 1 and .[0].bytes > 1000
      and (.[0].source | startswith("https://cran.r-project.org/")))' "${tmp}/result.json" >/dev/null || fail "$(cat "${tmp}/result.json")"
  # The commands of a session, from ARCHITECTURE.md.
  # shellcheck disable=SC2016 # The shell in the container expands them.
  local session='cp -Rn /opt/env/share/inflexa/home/. "$HOME/" && Rscript --vanilla -e "$1"'
  use data/gen-1 default bash -c "${session}" bash "${code}; stopifnot(any(grepl('MIT', readLines(file))))"

  # An install without `--data` keeps the archive with the data.
  install data-later data --conda r-hexbin
  jq -e '.data == []' "${tmp}/result.json" >/dev/null || fail "$(cat "${tmp}/result.json")"
  use data/gen-2 default bash -c "${session}" bash "${code}"

  packages=(--cran praise --data 'r-praise=download.file("https://cran.r-project.org/web/licenses/MIT", "~/license")')
  ! install data-network-stop network "${packages[@]}" || fail "no question: $(cat "${tmp}/result.json")"
  attest
  rc=0
  install data-network network "${packages[@]}" --attestations "${tmp}/claims.json" || rc=$?
  [[ "${rc}" -eq 1 && -z "$(ls -A "${tmp}/network")" ]] || fail "exit ${rc}, not 1: $(ls -A "${tmp}/network")"
  grep -q "does not work in a session" "${tmp}/install.log" || fail "$(cat "${tmp}/install.log")"

  local image="${hostile}"
  CPU_COUNT=3 GITHUB_TOKEN=canary install data-first-use first-use --cran firstuse --cran jobs-r
  jq -e '.gets_data == [{package: "r-firstuse", namespace: "firstuse",
    arguments: "--cran firstuse --data \u0027r-firstuse=<R code>\u0027"}]' "${tmp}/result.json" >/dev/null || fail "$(cat "${tmp}/result.json")"
}

# A package of CRAN and one of conda-forge that do not permit commercial use, and a wheel whose license
# text the check does not know.
case_licenses() {
  local rc=0 packages=(--cran fishstat --conda pymixbox --pypi supervisor)
  install licenses-stop licenses "${packages[@]}" || rc=$?
  [[ "${rc}" -eq 6 && -z "$(ls -A "${tmp}/licenses")" ]] || fail "exit ${rc}, not 6: $(ls -A "${tmp}/licenses")"
  ! grep -qx "project-install: build" "${tmp}/install.log" || fail "a build starts before the stop"
  jq -e '.outcome == "needs-attestation" and ([.packages[] | [.ecosystem, .name, .reason]] ==
    [["conda", "pymixbox", "limited"], ["conda", "r-fishstat", "limited"], ["pypi", "supervisor", "unknown"]])
    and all(.packages[]; .text != "")' "${tmp}/result.json" >/dev/null || fail "$(cat "${tmp}/result.json")"

  attest
  install licenses-attested licenses "${packages[@]}" --attestations "${tmp}/claims.json"
  use licenses/gen-1 default Rscript --vanilla -e 'stopifnot(nrow(fishstat::species) > 1000)'
  use licenses/gen-1 default python -c 'import mixbox, supervisor'
  [[ "$(jq -S . "${tmp}/licenses/gen-1/attestations.json")" == "$(jq -S . "${tmp}/claims.json")" ]] ||
    fail "the claims of gen-1: $(cat "${tmp}/licenses/gen-1/attestations.json")"
  install licenses-later licenses --conda r-praise
  cmp "${tmp}/licenses/gen-1/attestations.json" "${tmp}/licenses/gen-2/attestations.json" || fail "gen-2 has other claims"
}

case_ready() {
  local image="${hostile}" files
  files="$(fingerprint "${base}")"
  # `writes` passes only when it cannot write into its prefix.
  GITHUB_TOKEN=canary install ready ready --cran writes --conda r-praise --pypi polars --tool seqkit
  decided_by ""
  same_environment ready/gen-1 default env
  same_environment ready/gen-1 tools tools
  [[ "$(fingerprint "${base}")" == "${files}" ]] || fail "an install changed the base"

  install ready-nothing nothing --conda bottleneck
  grep -qx "project-install: check" "${tmp}/install.log" || fail "the base does not have bottleneck"
  ! grep "makes the complete environment" "${tmp}/install.log" || fail "a reason for a check of nothing"

  runtime_image="${without_layer}" install ready-image image --conda r-praise
  decided_by "\`layer\` exits 2"
  ! grep "unrecognized subcommand" "${tmp}/install.log" || fail "the user sees the message of a step that is absent"

  # `-v` takes a path with a comma, and `--mount` does not.
  local first="${base}" log="${tmp}/stopped.log" stopped rc=0
  mkdir "${tmp}/a,b"
  mv -- "${first}" "${tmp}/a,b/base"
  base="${tmp}/a,b/base" install ready-refused refused --conda r-praise
  decided_by "\`check\` on the ready base exits 125"
  grep -q "lowerdir=" "${tmp}/install.log" || fail "no message of Docker: $(cat "${tmp}/install.log")"
  mv -- "${tmp}/a,b/base" "${first}"

  mkdir "${tmp}/stopped"
  # Job control gives the script a process group of its own, as a terminal does.
  set -m
  GITHUB_TOKEN=canary "${root}/scripts/project-install.sh" --project "${tmp}/stopped" --base "${base}" \
    --cache "${cache}" --provisioner-image "${hostile}" --runtime-image "${runtime}" --cran sleeps >"${log}" 2>&1 &
  stopped="$!"
  set +m
  until docker ps --no-trunc --filter "volume=${tmp}/stopped" --format '{{.Command}}' | grep -q "install check"; do
    kill -0 "${stopped}" || fail "no check: $(cat "${log}")"
    sleep 1
  done
  kill -INT -- "-${stopped}"
  wait "${stopped}" || rc=$?
  [[ "${rc}" -eq 130 ]] || fail "Ctrl-C exits ${rc}: $(cat "${log}")"
  ! grep "complete environment" "${log}" || fail "the install goes on after Ctrl-C"
  [[ -z "$(ls -A "${tmp}/stopped")" ]] || fail "Ctrl-C left: $(ls -A "${tmp}/stopped")"
}

case "$(docker version --format '{{.Server.Arch}}')" in
  amd64) platform="linux-64" ;;
  arm64) platform="linux-aarch64" ;;
  *) fail "unknown architecture of the docker server" ;;
esac
sha256=(sha256sum)
command -v sha256sum >/dev/null || sha256=(shasum -a 256)

mkdir "${cache}" "${tmp}/cases"
channel_config=()
if [[ -n "${given_base}" ]]; then
  base="$(real_dir "${given_base}")"
  printf '[default]\nr2_channel = "%s"\n' "${channel}" >"${tmp}/channel.toml"
  channel_config=(--config "${tmp}/channel.toml")
else
  build_images
  build_base
  record base 0 0
fi

# run_case <name>: each case has a folder of its own. All of them share the base and the cache.
run_case() {
  tmp="${tmp}/cases/$1"
  "case_$1"
  echo "ok: $1"
}

# worker <name>...: each worker goes through all cases, and the one that makes the folder of a case runs it.
worker() {
  local name
  for name; do
    mkdir "${tmp}/cases/${name}" 2>/dev/null || continue
    echo "start: ${name}"
    # Not `run_case || ...`, because Bash then ignores `set -e` in the case.
    run_case "${name}" >"${tmp}/cases/${name}.log" 2>&1 &
    if wait "$!"; then
      touch "${tmp}/cases/${name}.passed"
    fi
    cat "${tmp}/cases/${name}.log"
  done
}

# run_together <name>...: `failed` gets each case without the mark of a success, thus also the cases of
# a worker that stopped.
run_together() {
  local name i workers=()
  for ((i = 0; i < jobs; i++)); do
    worker "$@" &
    workers+=("$!")
  done
  wait "${workers[@]}" || :
  failed=""
  for name; do
    [[ -e "${tmp}/cases/${name}.passed" ]] || failed+="${name} "
  done
}

# The cases of the check of `run_together`.
case_passes() { :; }
case_fails_by_command() {
  false
  echo "the case goes on after a failed command"
}
case_fails_by_text() { fail "on purpose"; }

together=()
alone=()
for name in "${cases[@]}"; do
  # `jobs` needs the free memory of the machine. `ready` moves the base, and a command of the
  # background ignores the Ctrl-C that it sends.
  if [[ "${jobs}" -eq 1 || "${name}" == jobs || "${name}" == ready ]]; then
    alone+=("${name}")
  else
    together+=("${name}")
  fi
done
if [[ ${#together[@]} -gt 0 ]]; then
  (
    tmp="${tmp}/on-purpose"
    mkdir -p "${tmp}/cases"
    run_together fails_by_command passes fails_by_text >/dev/null
    [[ "${failed}" == "fails_by_command fails_by_text " ]] || fail "the suite does not see each failed case: '${failed}'"
  )
  run_together "${together[@]}"
  [[ -z "${failed}" ]] || fail "these cases failed: ${failed}"
fi
for name in ${alone[@]+"${alone[@]}"}; do
  mkdir "${tmp}/cases/${name}"
  echo "start: ${name}"
  (run_case "${name}")
done
echo "project-install: each case passed"
column -t "${times}"
