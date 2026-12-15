# PyPI fixture: the scanpy, anndata, and numpy conflict

This tree is an offline snapshot of the PyPI Simple API (PEP 691 JSON) and of the wheel metadata (PEP 658) for the regression test of `solve` (#36). A server of this tree must obey these route rules:

- Serve `simple/<name>/index.json` at `/simple/<name>/` with the media type `application/vnd.pypi.simple.v1+json`.
- Serve each file of `files/` at `/files/<file>`.

A plain directory server answers `/simple/<name>/` with a directory listing, and the resolver then finds no version.

The tree keeps these facts from PyPI:

- the names and the versions
- the wheel file names for CPython 3.12 on `manylinux` `x86_64`, or the pure Python wheel
- the `requires-python` of each wheel, and the sha256 of each wheel

The tree changes these facts:

- `Requires-Dist` keeps only the requirements on the packages of this tree, without extras. The text comes from the `requires_dist` of the PyPI JSON API, which writes the markers of `pandas` with `python_version`.
- `anndata 0.13.2` has the requirement `numpy==2.5.2`, the edge of the incident in #36. On PyPI, it has the requirement `numpy>=2.1`.
- The index pages give `"core-metadata": true`, not a hash. Thus an edit of a metadata file is the only change that an edit of a requirement makes necessary.
- The wheels are not in the tree, because `solve` reads only the metadata.
