# Tasks

- [x] 1. Prove red-first on `origin/main` `scripts/base-catalog/check.sh` for negative `pkg-cache/` symlink cases and `pkg-cache` bind-source link case.
- [x] 2. Add `scripts/base-catalog/check-links.py` using `os.scandir` + `is_symlink()`, kernel `os.stat` (`ELOOP`, `ENOTDIR`, `ENOENT`), `os.path.realpath(strict=True)`, and `os.path.commonpath` with `--allow-dangling` for `pkg-cache/`.
- [x] 3. Update `scripts/base-catalog/check.sh` to add `python3` to the start-up tool assertion, `lstat` `${mountpoint}/pkg-cache` before the first container, and run `/usr/bin/python3 -I /catalog/check-links.py` in two separate `--builder` containers as `--user 1000:1000`.
- [x] 4. Add plain-temp-tree unit tests (no Docker) for `check-links.py` and shrunk repack wiring cases to `scripts/base-catalog/test.sh`.
- [x] 5. Run `openspec validate pkg-cache-symlink-containment --strict`, `shellcheck`, and `scripts/base-catalog/test.sh` through `bell-labs permit --`.
