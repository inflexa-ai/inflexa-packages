# Proposal

## Why

No check uses the published packages as a user gets them. The gates of `packages.yml` run on the builders before the publication, and `smoke-live` installs one package. Thus a package that is absent from the channel, does not install with the others, or gives a wrong result is found by a user first (issue #10).

## What Changes

- A new workflow `acceptance.yml` runs on GitHub-hosted runners for the two architectures: by hand with the URL of a channel, and as the last job of a run of `packages.yml` that publishes. It is no gate of a pull request.
- `scripts/acceptance/run.sh` does the work, thus a person can run it on one machine against a local channel. It has three parts: the library tests, the installs of a user, and one Markdown summary.
- The tests of `scripts/lib-validator/` of `inflexa-ai/inflexa` move to `scripts/acceptance/tests/`, without the ones for packages that the catalog does not have (`remotes`, `devtools`, `CVXR`) and `BiocManager`. The browser test of `kaleido` stays in `inflexa`, because `runtime` has no browser.
- Until the base catalog image is published, `scripts/acceptance/base.sh` makes a directory with the layout of the image from the channel. With `--base <dir>`, the suite uses the mounted image in its place.
- `scripts/project-install/test.sh` gets `--base <dir>`: its cases then run on that base with the published images, and no binary of the commit. It also gets the cases that the issue names and the test does not have.
- `scripts/project-install.sh` names images that have `inflexa-pkg install`. The pins of `scripts/dag-ci/common.sh` have `inflexa-pkg` 0.2.0, which does not have it, thus the documented command fails today.

## Capabilities

### New Capabilities

- `acceptance-suite`: the acceptance run on published artifacts.

### Modified Capabilities

- `pkg-materialize`: symlink mode also copies the scripts of `ld`. The suite found that code that compiles at run time does not link in a prefix of symlinks.
- `dag-ci-r2-publish`: the job `acceptance` after `smoke-live`, and the test of PyYAML can import `yaml`.

## Impact

- New: `.github/workflows/acceptance.yml`, `scripts/acceptance/`.
- Changed: `.github/workflows/packages.yml` (one job after `smoke-live`), `scripts/project-install.sh` (the default images), `scripts/project-install/test.sh`, `scripts/check-python-imports.py`, `README.md`, `ARCHITECTURE.md`.
- `scripts/dag-ci/build.sh` and `common.sh` do not change.
- No runtime variable, no secret, no permission other than `contents: read`.
