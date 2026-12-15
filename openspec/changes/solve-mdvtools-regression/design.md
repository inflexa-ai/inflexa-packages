# Design

## Fixture

The tree of #40 grows in place, with its route rules and its trim: `Requires-Dist` keeps only the requirements on the packages of the tree, without extras. The requirements under an `extra ==` marker go too. The trim of extras changes no result: the only extra on a package of this tree that a file of the tree requests is `scanpy[leiden]` of `mdvtools 1.4.0`, and that extra names only packages outside the tree. The tree also holds the versions that `mdvtools 1.3.0` and `1.4.0` need: their exact pins of `anndata`, `scanpy`, and `pandas`, and `numpy 2.2.6`, the newest `numpy` in their range `<2.3.0`. Thus a later case that rejects `mdvtools 1.4.0` tests the base catalog, not a missing version. `anndata 0.13.5` is in the tree, so that case D tests the preference of the base version, not the only version.

## Base catalog of case D

`anndata 0.13.2` of the tree needs `numpy ==2.5.2` (the edge of #40). Thus the base catalog of case D holds `numpy 2.5.2`, and each base package agrees with the others: `anndata 0.13.2`, `contourpy 1.4.0`, `h5py 3.16.0`, `matplotlib 3.11.1`, `numpy 2.5.2`, `pandas 2.3.3`, and `scanpy 1.12.6`.

## Assertions

Case D asserts on the `--json` result (`outcome`, `dropped`) and on each PyPI record of the lock by name, so that a second copy of a package shows. Each base package keeps its base version. The lock records the real wheel and sha256 of `inflexa-mdvtools`. No archive is downloaded. Before the solve, the test makes sure that the index holds `anndata 0.13.5`.
