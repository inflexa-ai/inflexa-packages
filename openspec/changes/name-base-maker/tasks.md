# Tasks

## 1. inflexa-pkg

- [x] 1.1 The tests of the manifest fail on the old code: another `base.lock`, another prefix with the same text, another release, an absent field
- [x] 1.2 `materialize --base` and `install layer` compare the manifest, and the search in the text files goes away
- [x] 1.3 The reason is in the JSON of `materialize`
- [x] 1.4 `FILES_SINCE`, and the test of the digest with a mutant for each kind of file

## 2. The makers of a base

- [x] 2.1 `build.sh` writes the version, and `check.sh` compares it, with defect cases
- [x] 2.2 `unpack-base.sh` writes the manifest

## 3. The end

- [x] 3.1 `ARCHITECTURE.md` and `README.md`
- [x] 3.2 The proof on the real image of both platforms: a layer for a project that only adds a package
