set -euo pipefail
case "$(uname -m)" in x86_64) s=linux-64; t=x86_64-unknown-linux-musl;; aarch64) s=linux-aarch64; t=aarch64-unknown-linux-musl;; esac
T="${RUNNER_TEMP}"; C=https://packages.inflexa.dev; pkg="$PWD/target/$t/release/inflexa-pkg"; cat_="$PWD/target/$t/release/inflexa-catalog"
"$cat_" check-corrections
target/release/inflexa-r-recipes generate --sources r-sources.toml --lock r-lock.json --channel "$C" --corrections corrections.toml --out "$T/recipes" | grep -v ^skipped || true
cp -R python-recipes/. "$T/recipes/"
"$cat_" dag-plan --recipes-dir "$T/recipes" --channel "$C" --lock pixi.lock --r-lock r-lock.json --out-dir "$T/plan"
mkdir -p "$T/out" "$T/cache" "$T/gate"
bash scripts/dag-ci/build.sh --plan "$T/plan/plan.json" --branch-slug probe --recipes-dir "$T/plan/recipes-$s" --target-platform $s --noarch-build-platform linux-64 \
  --output-dir "$T/out" --cache-dir "$T/cache" --channel "$C" --lock pixi.lock --inflexa-pkg-bin "$pkg" --inflexa-catalog-bin "$cat_" --parallel-builds 1:4
cp -R "$T/out/$s" "$T/gate/"; m="$T/out/manifest-$s.sha256"; [[ $s == linux-aarch64 ]] && m="$T/out/manifest.sha256"
cat "$m"
bash scripts/dag-ci/gate.sh packages --packages-dir "$T/gate" --manifest "$(sha256sum "$m" | cut -d' ' -f1):$m" --platform $s --lock pixi.lock --exceptions check-exceptions.toml \
  --cache-dir "$T/cache" --branch-slug probe --channel "$C" --inflexa-pkg-bin "$pkg" --inflexa-catalog-bin "$cat_"
echo "T6 gate ok"
source .github/probe/common.sh
f=("$T/out/$s"/r-preprocesscore-1.76.0-*_1.conda); echo "T6 package ${f[0]##*/}"
mkdir "$W/x" "$W/p"; unzip -q "${f[0]}" -d "$W/x"; zstd -dc "$W"/x/pkg-*.tar.zst | tar -x -C "$W/p"; chmod -R a+rX "$W/p"
bad=0
E=(-e "R_LIBS=/w/p/lib/R/library")
in_base Rscript -e 'cat("T6 library", dirname(find.package("preprocessCore")), "\n")'
check() { echo "== $1"; in_base Rscript "$2" > "$W/log" || true; cat "$W/log"; grep -q '^PASS' "$W/log" && ! grep -q FAIL "$W/log" || bad=1; }
for x in preprocessCore WGCNA minfi; do check "$x" "/acceptance/tests/$x.R"; done
check affy /probe/affy.R
E=(); echo "== affy with the public package, for comparison"; in_base Rscript /probe/affy.R || true
exit $bad
