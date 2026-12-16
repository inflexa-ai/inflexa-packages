## 1. Update `pixi.toml` and `ARCHITECTURE.md`

- [x] 1.1 Move `matplotlib-venn`, `ms-deisotope` (as `ms_deisotope`), `scikit-survival`, `pandas` (`"<3"`), `pillow` (`">=13"`), and `statsmodels` (`">=0.14.5"`) from `[pypi-dependencies]` to `[dependencies]` in `pixi.toml`.
- [x] 1.2 Add `conda-forge` `[dependencies]` entries for transitive PyPI sdist packages (`python-annoy`, `autograd-gamma`, `blitzgsea`, `docrep`, `fbpca`, `flowio`, `loompy`, `minisom`, `nglview`, `pims`, `pyvis = "==0.3.1"`), solver guardrails (`python-dateutil = "<3"`, `mpmath = "<1.4"`), and `brotli-python = "*"` alongside `zopfli = "*"` in `[pypi-dependencies]` to preserve `fonttools[woff]`.
- [x] 1.3 Add `xorg-libx11 = { version = "*", channel = "conda-forge" }` to `[feature.tools.dependencies]` so `tk`'s `libtk8.6.so` resolves `libX11.so.6` in `tools`.
- [x] 1.4 Update `pixi.toml` `[pypi-dependencies]` header comment and `ARCHITECTURE.md` package-sources table for hybrid `conda-forge`/PyPI Python resolution.

## 2. Regenerate and Verify `pixi.lock`

- [x] 2.1 Add named integration tests in `crates/inflexa-catalog/tests/catalog_integration.rs` for the new `catalog-manifest` spec scenarios (and verify test-first failure before adding `brotli-python` and moving `pillow`/`statsmodels`).
- [x] 2.2 Run `pixi lock` with `pixi 0.86.0` to update `pixi.lock` for `linux-64` and `linux-aarch64`.
- [x] 2.3 Run `pixi lock --check`, `inflexa-catalog check-lock --path pixi.lock`, `cargo test --locked --workspace`, `cargo clippy`, and `cargo fmt --check` through `bell-labs permit --`.

## 3. Document Version Diff and Remaining Non-Wheel Records

- [x] 3.1 Record the lockfile version diff and the 10 remaining Part 2 non-wheel PyPI records with reasons in `design.md` and the PR description.
