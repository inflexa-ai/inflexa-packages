# Tasks

## 1. The image

- [x] 1.1 The fixture has a `noarch: python` package, and the test that Python compiles no source fails on the old `build.sh`
- [x] 1.2 `compile-pyc.py make` in `build.sh`
- [x] 1.3 `compile-pyc.py check` in `check.sh`, with defect cases
- [x] 1.4 Two builds give the same bytes

## 2. Findings of #132

- [x] 2.1 C6: the reason of a text that is no release names `manifest.json`
- [x] 2.2 C5: the digest test counts the RECORD line of each file without the prefix

## 3. The end

- [x] 3.1 `ARCHITECTURE.md`
- [x] 3.2 The proof on the real image of the two platforms: the times, the sizes, equal bytes, `check.sh`, an install with a layer, and a complete environment that compiles no source of a wheel or of a `noarch` package
