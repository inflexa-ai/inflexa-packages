# Tasks

## 1. The publication

- [x] 1.1 The fake of the AWS CLI gives the errors of S3 with the names, knows only the credentials of the role, and refuses a key outside `base-catalog/`
- [x] 1.2 A test shows that `publish.sh` prints the names, and fails before the change
- [x] 1.3 `publish.sh` takes the role itself, and prints only the operation, the error code, and the key
- [x] 1.4 `base-catalog.yml` takes the names from the secrets of the environment

## 2. The acceptance on the image

- [x] 2.1 `acceptance.yml` mounts the image of the calling run after a comparison of its SHA-256
- [x] 2.2 `base-catalog.yml` calls `acceptance.yml` after the publication
- [x] 2.3 A trial on hosted runners: the image of the two platforms, then the suite with 0 FAIL and 0 WAITS
- [x] 2.4 A trial of `publish.sh` with the real images and the AWS CLI of the runner
- [x] 2.5 A trial of `acceptance.yml` with the SHA-256 of an image, with another SHA-256, and with none

## 3. The end

- [x] 3.1 `ARCHITECTURE.md` names the trap of the log
- [x] 3.2 Drop the temporary workflow
