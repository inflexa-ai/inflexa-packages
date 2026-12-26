#!/usr/bin/env python3
"""The warm workload of the fixture: a ufunc that a later run loads, a kernel that no run loads, and a parallel loop."""
import time

import numba
import numpy as np
from numba import njit
from numba.tests.npyufunc.cache_usecases import direct_ufunc_cache_usecase


def with_closure(value):
    # numba keys the entry on the closure, thus each run compiles it again.
    @njit(cache=True)
    def closure_kernel(x):
        return x + value

    return closure_kernel


@njit(parallel=True)
def parallel_sum(count):
    total = 0
    for i in numba.prange(count):
        total += i
    return total


parallel_sum(10)
# Without the variable of the image, Numba also takes OpenMP here, because the fixture has no TBB.
layers = numba.config.THREADING_LAYER_PRIORITY
if layers[0] != "omp" or numba.threading_layer() != "omp":
    raise SystemExit(f"Numba takes {numba.threading_layer()} from {layers}, not OpenMP first")
print(direct_ufunc_cache_usecase()(np.arange(3)), with_closure(time.time_ns())(1))
