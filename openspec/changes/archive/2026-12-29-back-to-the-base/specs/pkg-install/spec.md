## ADDED Requirements

### Requirement: A package comes back also when no channel gives its archive
When a channel does not list one archive of a package any more, and the base or the active generation has it, an install SHALL give the same generation as before, when the channel still lists another archive of the package that the requests permit. When it lists none, the next channel that has one SHALL count, as in a new project. A package of the base SHALL also come back when a channel with a higher priority has another version of it. In a named environment, a package that the project built for `default` SHALL still come before the one of the base, also when its request leaves. When the project had another version of a package, the version of the base SHALL come back, and its build can be another one of the same version. After the removals of an install, only the archives of the base and of the packages that stay SHALL count, as after an install with only the removals.

#### Scenario: The channel does not have the version of the base
- **WHEN** the base has `lib` 1.0, a request moved the project to `lib` 2.0, the channel withdraws `lib` 1.0, and an install removes the request
- **THEN** the new generation has `lib` 1.0 of the base

#### Scenario: Another channel hides the version of the base
- **WHEN** the base has `lib` 1.0, a request moved the project to `lib` 3.0 of a channel before the one of `lib` 1.0, and an install removes the request
- **THEN** the new generation has `lib` 1.0 of the base

#### Scenario: The channel withdraws the version of a request
- **WHEN** a request needs `lib` 2.0, the channel withdraws it, and an install removes another request
- **THEN** `lib` 2.0 stays with its archive

#### Scenario: The channel withdraws the build of a request
- **WHEN** a request in `default`, in a named environment, or in `tools` needs another build of the version of the base, the channel withdraws this build, and an install removes another request
- **THEN** this build stays with its archive

#### Scenario: Only a withdrawn archive needs a package of the channel
- **WHEN** the project has `tool` 2.0, which needs `helper`, the channel withdraws `tool` 2.0 and still has `tool` 1.0, and a new request permits only an older `helper`
- **THEN** the new generation has `tool` 2.0 and the older `helper` of the channel

### Requirement: The provider of a removed PyPI package
For a removed PyPI request, `removed` SHALL name the conda package that the solver takes as this PyPI package, and no other one. `changed` SHALL name a wheel as the successor of a conda package only when this package was the provider of the name. A request SHALL need this package for a PyPI name only when the package is the provider of this name.

#### Scenario: Two conda packages give the removed PyPI package
- **WHEN** the environment has `demo` and `demo-base` of conda, which give the PyPI package `demo`, and an install removes the PyPI request `demo`
- **THEN** `package` in `removed` is `demo`

#### Scenario: A conda package without a Python version is not the PyPI package
- **WHEN** the environment has the wheel `demo` and the conda package `demo` in the version `9e`, which is not one of PEP 440, and an install removes the PyPI request `demo`
- **THEN** `package` in `removed` is null
