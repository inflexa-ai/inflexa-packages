# PyPI fixture: regressions of solve

This tree is an offline snapshot of the PyPI Simple API (PEP 691 JSON) and of the wheel metadata (PEP 658) for the regression tests of `solve`:

- the `scanpy`, `anndata`, and `numpy` conflict (#36)
- the `inflexa-mdvtools` and `anndata` conflict (#42)

`project.toml` is the request of #36. The acceptance suite solves the same file on the live channels (`scripts/project-install/test.sh`, case `scanpy`).

A server of this tree must obey these route rules:

- Serve `simple/<name>/index.json` at `/simple/<name>/` with the media type `application/vnd.pypi.simple.v1+json`.
- Serve each file of `files/` at `/files/<file>`.

A plain directory server answers `/simple/<name>/` with a directory listing, and the resolver then finds no version.

The tree keeps these facts from PyPI:

- the names, and the versions that the index pages list
- the wheel file names for CPython 3.12 on `manylinux` `x86_64`, or the pure Python wheel
- the `requires-python` of each wheel, and the sha256 of each wheel

The tree changes these facts:

- An index page can omit versions of PyPI, and it has one wheel for each version. For example, PyPI also has `anndata 0.13.4`.
- Each metadata file holds only `Metadata-Version: 2.1`, `Name`, `Version`, `Requires-Python`, and `Requires-Dist`, in that order. The text comes from the PEP 658 metadata files of PyPI.
- `Requires-Dist` keeps only the requirements on the packages of this tree. The trim removes each requirement under an `extra ==` marker, and each extra of a requirement.
- The trim of extras changes no result. `mdvtools 1.4.0` requests `scanpy[leiden]`, and no other file of the tree requests an extra on a package of this tree. The `leiden` extra names only packages outside the tree.
- `anndata 0.13.2` has the requirement `numpy==2.5.2`, the edge of the incident in #36. On PyPI, it has the requirement `numpy>=2.1`.
- The index pages give `"core-metadata": true`, not a hash. Thus an edit of a metadata file is the only change that an edit of a requirement makes necessary.
- The wheels are not in the tree, because `solve` reads only the metadata.

For #42, the tree holds these versions:

- `inflexa-mdvtools 1.3.0.post1`, and each `mdvtools` wheel (1.1, 1.2.4, 1.3.0, 1.4.0)
- the exact pins of `mdvtools 1.3.0` and `1.4.0`: `anndata 0.12.2`, `scanpy 1.11.4`, and `pandas 2.3.2`
- `numpy 2.2.6`, the newest `numpy` in their range `<2.3.0`
- `anndata 0.13.5`, the second copy of the incident
