## MODIFIED Requirements

### Requirement: `load-check` and `elf-audit` results
The `load-check` and `elf-audit` results with the outcome `passed` or `failed` SHALL hold `prefixes`, a list with one entry for each checked prefix. A `load-check` entry SHALL have `prefix`, `python_modules_checked`, `r_namespaces_checked`, `r_batches_run`, and `cli_binaries_checked`. An `elf-audit` entry SHALL have `prefix` and `elf_files_audited`. A `failed` result SHALL also hold `failures`, which is not empty. A `load-check` failure SHALL have `prefix`, `category` (`python`, `r`, or `cli`), `target`, and `detail`. An `elf-audit` failure SHALL have `prefix`, `file`, and `detail`.

#### Scenario: Load-check failure as data
- **WHEN** `load-check --json` runs on a prefix where a CLI binary cannot load a shared library
- **THEN** it exits `1`, `outcome` is `failed`, and `failures` holds an entry with the category `cli`, the binary as `target`, and the absent SONAME in `detail`

#### Scenario: ELF audit failure as data
- **WHEN** `elf-audit --json` runs on a prefix where an ELF file needs an absent SONAME
- **THEN** it exits `1`, `outcome` is `failed`, and `failures` holds an entry with the file and the absent SONAME in `detail`
