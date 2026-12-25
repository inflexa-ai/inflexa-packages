# pkg-materialize

## MODIFIED Requirements

### Requirement: Cross-filesystem and read-only cache linking uses symlinks without EXDEV
When `pkg-cache/` resides on a different filesystem or a read-only mount where hardlinks fail with `EXDEV` or `EROFS`, `inflexa-pkg materialize` SHALL never write to `pkg-cache/` and SHALL link unpatched regular files into the target prefix using symlinks pointing to the canonical cache paths, while copying and patching prefix-placeholder files, preserving intra-package softlinks, and generating `noarch: python` entry points. In this mode, `inflexa-pkg materialize` SHALL copy each unpatched regular file of a conda package or of the payload of a cached PyPI wheel whose meaning depends on its real path: an ELF file with `PT_INTERP` or of the type `ET_EXEC`, a file that starts with `#!` and has an execute bit, and a script of `ld`, which is a file with the suffix `.so` or `.a` that is not empty and is neither an ELF file nor an archive. The execute bit of an `ET_DYN` ELF file without `PT_INTERP` SHALL not count. A copy SHALL be a new file with the content of the cache file or a reflink, never a hardlink, and SHALL keep the mode bits of the cache file. Each other unpatched regular file SHALL be a symlink. The conda prefix record SHALL give a copied file the path type `hardlink`. The rule SHALL also apply to each file that `uv` links into `--prefix` for a cached PyPI wheel, also a file that it moves from `.data/` into its scheme root. The `.dist-info` and `.data` trees of a cached PyPI wheel with read-only metadata SHALL be staged copies.

#### Scenario: Cross-filesystem read-only cache produces symlinks without EXDEV
- **WHEN** `pkg-cache/` resides on a separate read-only filesystem from `--prefix` where `hard_link` fails with `EXDEV` or `EROFS`
- **THEN** `inflexa-pkg materialize` completes with exit code `0`, writes nothing inside `pkg-cache/`, creates symlinks in `--prefix` pointing to the canonical files inside `pkg-cache/` for unpatched regular files whose meaning does not depend on their real path, copies and patches prefix-placeholder files into `--prefix`, preserves intra-package softlinks, and links the payload files of unpacked cached PyPI wheels with the same rule via symlinks

#### Scenario: Symlink mode copies each file that executes and links each other file
- **WHEN** `inflexa-pkg materialize` runs in symlink mode, a conda package holds an `ET_EXEC` ELF file without `PT_INTERP` and without an execute bit, an `ET_DYN` ELF file with `PT_INTERP` and without an execute bit, a script with `#!` and an execute bit, an `ET_DYN` ELF file of 256 KiB with an execute bit and without `PT_INTERP`, an `ET_DYN` ELF file without an execute bit, an `ET_REL` ELF file with an execute bit, a truncated ELF file with an execute bit, a script with `#!` and without an execute bit, a header-only `ET_EXEC` ELF file whose program headers are past the end of the file, and a text file with an execute bit, a cached PyPI wheel with write bits holds an `ET_EXEC` payload file, an `ET_DYN` payload file with an execute bit, a Python module, an `ET_EXEC` file in `.data/scripts`, and a 64 KiB file in `.data/data`, and a cached PyPI wheel with a read-only `RECORD` holds an `ET_EXEC` payload file, an `ET_DYN` payload file with an execute bit, and a Python module
- **THEN** each file that executes is a new regular file in `--prefix` with the content and the mode bits of its cache file and one link, the file of `.data/scripts` is a regular file in `bin/`, each other file is a symlink (also the file of `.data/data` at its scheme root) to its canonical cache file, the conda prefix record gives the copied conda files the path type `hardlink` and the linked conda files the path type `softlink`, the copies are the only regular files of the payload in `--prefix`, and the regular files of the payload in `--prefix` hold less than one tenth of the payload bytes

#### Scenario: An executable with a cross-package `$ORIGIN` dependency passes the audits
- **WHEN** `inflexa-pkg materialize` runs offline in symlink mode from a read-only `pkg-cache/` on another mount, and an `ET_EXEC` file of one package with `DT_RPATH` `$ORIGIN/../lib` needs a library of another package
- **THEN** each symlink of `--prefix` resolves inside `--prefix` or inside `pkg-cache/`, and `inflexa-pkg elf-audit` and `inflexa-pkg load-check` with `--pkg-cache` exit with code `0`, with no finding

#### Scenario: The linker finds the libraries of a sysroot in symlink mode
- **WHEN** a conda package holds `sysroot/usr/lib64/libdemo.so`, a text file with `GROUP ( /lib64/libdemo.so.6 )`, and `sysroot/lib64/libdemo.so.6`, `inflexa-pkg materialize` runs in symlink mode, and `ld --sysroot=<prefix>/sysroot` links with `-ldemo`
- **THEN** the text file is a regular file in `--prefix`, and `ld` exits with code `0`

### Requirement: Materialize reports symlink-mode executable copy bytes and total prefix bytes
`inflexa-pkg materialize` SHALL measure and report in `MaterializeSummary`:
- `copied_executable_bytes`: the exact sum in bytes of files copied strictly by the symlink-mode executable/script copy rule (`place_cache_file` for unpatched regular cache files of conda packages and cached PyPI wheels that match `PT_INTERP`, `ET_EXEC`, `#!` with an execute bit, or the rule for a script of `ld`). Prefix-placeholder copies, `no_link` copies, generated entry points, `.dist-info` metadata, custom archives, and non-symlink modes SHALL contribute `0` to `copied_executable_bytes`.
- `prefix_bytes`: the total logical size in bytes of the unique regular files reachable in the materialized prefix (counting each regular file and each cache-symlink target once per unique `(dev, ino)` so intra-prefix alias symlinks do not double-count).

#### Scenario: Symlink mode reports only executable-rule copies in copied_executable_bytes
- **WHEN** `inflexa-pkg materialize` runs in symlink mode on a cache containing a large prefix-placeholder file, a symlinked shared library, and an executable copied by the `#33` rule
- **THEN** `copied_executable_bytes` equals the byte size of the `#33`-copied executable alone (excluding the prefix-placeholder file and the symlinked library), and `prefix_bytes` equals the total unique logical bytes of all installed files in the prefix

#### Scenario: Same-filesystem mode reports zero copied_executable_bytes
- **WHEN** `inflexa-pkg materialize` runs in same-filesystem hardlink/reflink mode
- **THEN** `copied_executable_bytes` is `0` and `prefix_bytes` equals the total unique logical bytes of all installed files in the prefix
