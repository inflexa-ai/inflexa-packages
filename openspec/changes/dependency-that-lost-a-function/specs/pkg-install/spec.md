## ADDED Requirements

### Requirement: An install names each lost function
`planned` and `activated` SHALL have `lost_names`: one object for each package and each of its dependencies whose newest version on CRAN does not export a name that the package imports. The object SHALL have the `package`, the `dependency`, `newest`, its newest version, `names`, the lost names, and `older`, the version that the new lock has in place of the newest one, or null when the generator found none. The list SHALL have the object when the install builds the package or the dependency, and not when it builds none of the two. The text output SHALL have one line for each object. Thus no install takes an older version in silence.

#### Scenario: A dependency lost a function
- **WHEN** the generator says that `r-demo` imports `%>%`, that `r-dep` 1.1.0 does not export it, and that the run takes 1.0.5, and the install builds the two
- **THEN** `lost_names` of `planned` and of `activated` has the object, and the text output of each has the line `` `r-demo` imports %>%, which `r-dep` 1.1.0 does not export, thus the install takes 1.0.5 ``

#### Scenario: A channel has the package that misses the name
- **WHEN** a channel gives `r-demo`, and the install builds `r-dep` 1.0.5
- **THEN** `lost_names` of `planned` and of `activated` has the same object

#### Scenario: The install takes another version of the dependency
- **WHEN** the recipe of `r-demo` permits at most `r-dep` 1.0.5, and a request gives `r-dep` 1.0.4 of a channel
- **THEN** `older` is 1.0.4

#### Scenario: The install builds none of the two packages
- **WHEN** a channel gives `r-demo` and `r-dep`
- **THEN** `lost_names` has no object
