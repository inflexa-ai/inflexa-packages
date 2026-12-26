## MODIFIED Requirements

### Requirement: Runtime user and environment contract
The `runtime` image SHALL run as `1000:1000` with `HOME=/home/sandbox` (mode `1777`, owner `1000`). Its environment SHALL be exactly the `runtime` contract of `ARCHITECTURE.md`: `PATH=/opt/env/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin`, `R_LIBS_SITE=/opt/env/lib/R/library`, `HOME`, `RGL_USE_NULL=TRUE`, `NUMBA_CPU_NAME=generic`, and `NUMBA_THREADING_LAYER_PRIORITY=omp tbb workqueue` on each architecture, without `LD_LIBRARY_PATH` or `PYTHONPATH`.

#### Scenario: runtime runs as uid 1000 with HOME mode 1777
- **WHEN** CI runs `id` and a `stat` of `HOME` in the `runtime` image with no `--user` option
- **THEN** the uid and the gid are `1000`, and `HOME` is `/home/sandbox` with mode `1777` and owner `1000`

#### Scenario: runtime environment equals the contract
- **WHEN** CI reads the environment of the `runtime` image config on each architecture
- **THEN** it holds exactly `PATH`, `R_LIBS_SITE`, `HOME`, `RGL_USE_NULL`, `NUMBA_CPU_NAME=generic`, and `NUMBA_THREADING_LAYER_PRIORITY=omp tbb workqueue` of the contract
