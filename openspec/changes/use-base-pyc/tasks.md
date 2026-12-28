# Tasks

## 1. The times of the sources

- [x] 1.1 A measurement on the real image: the kinds of `.pyc` files, their times, and the time of an import
- [x] 1.2 A test shows that Python does not use the `.pyc` files of the image, and fails before the change
- [x] 1.3 `build.sh` sets the times in the stage
- [x] 1.4 `check.sh` finds a source that lost its time, with two defect cases

## 2. The proof on the real image

- [ ] 2.1 On both platforms: two builds with the same bytes, `check.sh`, `python -v`, and the time of an import before and after

## 3. The end

- [x] 3.1 `ARCHITECTURE.md` names the times of the image
- [x] 3.2 No temporary workflow of the trials stays in the branch
