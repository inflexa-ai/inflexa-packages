## ADDED Requirements

### Requirement: `build` environment pins the provisioner toolchain to `default`
`pixi.toml` SHALL define the `build` environment from `[feature.build]` only (`no-default-feature = true`), with `gcc`, `gxx`, `gfortran`, `cmake`, `make`, `git`, `rattler-build`, and `uv` from `conda-forge`, in the solve group of `default`. Each package that `build` and `default` both lock SHALL have the same record in both environments for each platform.

#### Scenario: The build environment shares the compiler records of default
- **WHEN** `pixi lock --check` passes and `pixi.lock` is read for `linux-64` and `linux-aarch64`
- **THEN** `build` holds `gcc_impl`, `gxx_impl`, `gfortran_impl`, `cmake`, `make`, `git`, `rattler-build`, and `uv` for the platform, and each package name that `default` also holds has the same URL in both environments
