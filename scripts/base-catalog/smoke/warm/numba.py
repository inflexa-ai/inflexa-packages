#!/usr/bin/env python3
"""The warm workload of the fixture: a ufunc that a later run loads, and a kernel that no run loads."""
import time

import numpy as np
from numba import njit
from numba.tests.npyufunc.cache_usecases import direct_ufunc_cache_usecase


def with_closure(value):
    # numba keys the entry on the closure, thus each run compiles it again.
    @njit(cache=True)
    def closure_kernel(x):
        return x + value

    return closure_kernel


print(direct_ufunc_cache_usecase()(np.arange(3)), with_closure(time.time_ns())(1))
