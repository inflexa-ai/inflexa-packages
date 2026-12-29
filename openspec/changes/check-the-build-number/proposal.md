# Check the build number of a changed recipe

## Why

The plan builds a published version again only when its recipe has a higher build number. A pull request that corrects a recipe and forgets the number is green, `packages.yml` builds nothing, and each user keeps the defect with no message. The user approved a check in CI that stops such a pull request (issue #145).

## What Changes

- `inflexa-catalog check-corrections --base <checkout>` compares the inputs of each package with the ones of a base commit. It stops when they changed, and the version and the number did not.
- The job `rust` of `ci.yml` runs it in each pull request.
- `README.md` and `ARCHITECTURE.md` tell the rule and its limit.

## Impact

- Specs: `dag-ci-r2-publish`.
- Not in this change: a check of the generator itself. A change of its code can change many recipes at the same time.
