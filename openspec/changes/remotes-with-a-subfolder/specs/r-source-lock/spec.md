## MODIFIED Requirements

### Requirement: Only the sources file selects the commit of a repository
`lock` SHALL take code from a git repository only at a commit that `r-sources.toml` names. When only the `Remotes:` field of a package gives an absent dependency, `lock` SHALL fail and give the `[[github]]` lines to add. `lock` SHALL refuse a new or changed `[[github]]` entry whose `tag` does not resolve to its `commit`.

#### Scenario: A package of Remotes needs an entry
- **WHEN** a dependency is in no index, and the `Remotes:` field of a package names a repository that has it
- **THEN** `lock` fails with exit code `2`, gives the repository, the commit, and the subfolder when the entry has one, as a `[[github]]` entry, and changes no file
