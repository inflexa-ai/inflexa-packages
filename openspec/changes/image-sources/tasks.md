# Tasks

## 1. The followups of the channel part

- [x] 1.1 Refuse a commit that is not safe to extract (S15), and correct the test and the scenario of the redirect. Verify: each test fails without its fix, and the 27 git sources keep their bytes.

## 2. License texts and label (I1, I2)

- [x] 2.1 Add the checks to `check-runtime.sh` and `check-provisioner.sh`. Verify: they fail on the images of today.
- [x] 2.2 Copy the license texts and the recipes in the stage `toolchain`, remove the label, add `SOURCES.txt`. Verify: the checks pass, and an unknown expression stops the script.

## 3. The bundle (I3a, I3b, I3c, I3e, I3f)

- [x] 3.1 Add `inflexa-catalog fetch-recipe-sources`. Verify: a test for each case that stops the command.
- [x] 3.2 Add `images/source-bundle.sh` (`inputs`, `key`, `make`). Verify: a run on the real images, two runs with equal layers, and a test of the key.

## 4. The publication (I3d)

- [x] 4.1 Add `images/publish.sh`. Verify: a test on two local registries, also with an absent bundle.
- [x] 4.2 Change `images.yml`: the jobs `sources` and `bundle`, the local registry, and the script for the images and the lists. Verify: CI on the pull request.

## 5. Documents

- [x] 5.1 `README.md` and `ARCHITECTURE.md`. Verify: the command of `README.md` extracts a bundle.
