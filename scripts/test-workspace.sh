#!/usr/bin/env bash
# The tests of the workspace. `install.rs` of `inflexa-pkg` takes as long as all other test programs, and most of
# those wait, thus it runs beside them. The lines of the two parts come as they are made, thus a run that the time
# limit stops shows how far each part was.
#   scripts/test-workspace.sh
# Cargo also starts this script as the runner of each test program: `test-workspace.sh <program> [argument]...`.
set -euo pipefail

readonly longest="install"
if [[ $# -gt 0 ]]; then
  # Cargo names a program `<test>-<hash>`.
  if [[ "${1##*/}" =~ ^${longest}-[0-9a-f]+$ ]]; then
    echo "runs beside the others"
    exit 0
  fi
  exec "$@"
fi

# Cargo resolves the relative path of the runner below. An absolute path in its place breaks with a quote.
cd "$(dirname "${BASH_SOURCE[0]}")/.."
beside=""
trap '[[ -z "${beside}" ]] || kill -- "-${beside}"' EXIT

# Each command selects the workspace, because a part of it has other features and compiles again.
cargo test --locked --workspace --no-run
# Job control gives it a process group of its own. Without it, Ctrl-C does not stop a command of the background.
set -m
cargo test --locked --workspace --test "${longest}" </dev/null &
beside="$!"
set +m
others=0
cargo test --locked --workspace --config "target.'cfg(all())'.runner = ['scripts/test-workspace.sh']" || others=$?
rc=0
wait "${beside}" || rc=$?
beside=""
[[ "${rc}" -eq 0 ]] || echo "FAIL: the tests of ${longest}.rs" >&2
[[ "${others}" -eq 0 ]] || echo "FAIL: the tests of the other programs" >&2
[[ "${others}" -eq 0 ]] || exit "${others}"
exit "${rc}"
