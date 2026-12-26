# Design

## The order of the layers

Numba loads the first layer of `NUMBA_THREADING_LAYER_PRIORITY` that works. Its default is `tbb omp workqueue`. The image sets `omp tbb workqueue`. A script can still select one layer with `NUMBA_THREADING_LAYER`, which wins over the order.

Measured with Numba 0.68.1 and tbb 2023.2.0 on hosted runners with 4 CPUs, with the same result on linux-64 and linux-aarch64:

| Test | OpenMP first | TBB first |
| --- | --- | --- |
| Layer that `NNDescent` uses, also after the import of scanpy | `omp` | `tbb` |
| Different results in 300 calls of one parallel sum | 1 | 2 |
| Program of numba 10556, CPU limit 1 | 10 of 10 end | 10 of 10 hang |
| `NNDescent` on a second thread, CPU limit 1 | 4 of 4 end | 4 of 4 hang |
| `Pool` (fork) after the parent compiled or ran a parallel function, workers with a parallel loop | hangs | works |
| Warm caches that OpenMP made | replay passes | replay passes |

The hang of the `Pool` is the cost of OpenMP. `multiprocessing` starts a new worker for each one that OpenMP stops, thus the parent waits with no end and gets no error. On linux-aarch64, these ways out work with the new order: the start methods `spawn` and `forkserver`, and `NUMBA_THREADING_LAYER=tbb` for one script. `spawn` and `forkserver` need a program that is a file and the `__main__` guard, else the `Pool` hangs too. The last way brings the hang at a CPU limit of 1 back for that script.

## The owner of `NUMBA_NUM_THREADS`

Numba and OpenMP count the CPUs of the affinity mask. They do not read the CPU limit of the container. Measured on hosted runners with 4 CPUs, OpenMP first and TBB first:

| Platform | CPU limit | `NUMBA_NUM_THREADS` | Long loop, OpenMP | Long loop, TBB | `NNDescent`, OpenMP | `NNDescent`, TBB |
| --- | --- | --- | --- | --- | --- | --- |
| linux-64 | 1 | not set | 0.39 s | 0.22 s | 0.10 s | 0.05 s |
| linux-64 | 1 | 1 | 0.22 s | 0.22 s | 0.04 s | 0.04 s |
| linux-64 | 2 | not set | 0.19 s | 0.11 s | 0.03 s | 0.03 s |
| linux-64 | 2 | 2 | 0.11 s | 0.11 s | 0.03 s | 0.03 s |
| linux-aarch64 | 1 | not set | 0.20 s | 0.22 s | 0.01 s | 0.04 s |
| linux-aarch64 | 1 | 1 | 0.22 s | 0.22 s | 0.03 s | 0.03 s |

TBB reads the CPU limit. Thus this loss is a second cost of OpenMP first: with a CPU limit and no value, a loop on linux-64 takes up to 2 times as long as before this change.

Thus the loss depends on the machine, and linux-aarch64 with 4 CPUs shows none. More CPUs above the limit make the loss larger. On a linux-aarch64 machine with 12 CPUs and the limit 1, `NNDescent` took 0.21 s to 0.25 s with 12 threads and 0.03 s with 1. With no limit it took 0.06 s with 12 threads. Other programs used that machine, thus these numbers show the direction only.

**Decision: the caller that sets the CPU limit of a container also sets `NUMBA_NUM_THREADS` to that limit, rounded up, with a minimum of 1. It does this only if the user gave no value.**

- The caller knows the limit, and a variable of the container reaches each process, also one of `docker exec` or `kubectl exec`.
- A script that sets the variable before it imports Numba keeps its own value, because the environment of the container is only the start value.
- Without a CPU limit, the caller sets nothing.

Alternatives:

| Alternative | Why not |
| --- | --- |
| A start script in the image | `docker exec` and `kubectl exec` do not run it, thus the processes of a session can miss the value. The image has no `ENTRYPOINT` today |
| A `.pth` file or `sitecustomize` in the base | It reaches each Python process, but it runs at each start of Python, and the base then changes the environment of the user out of sight |
| A fixed number in the image | The image does not know the limit |

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| N1 | Each process that gets the environment of the `runtime` or `provisioner` image starts with OpenMP first. The workers of `inflexa-pkg load-check` do not get it: `load-check` clears the environment, and a worker only imports modules | `ENV` of the `runtime` stage in `images/Dockerfile` | `check_environment` of `images/check-runtime.sh`. `provisioner` starts from `runtime` | X1, D1, K6 |
| N2 | Numba obeys the order on the two platforms | Numba | `scripts/base-catalog/smoke/warm/numba.py` proves the name and the form of the variable, and that OpenMP loads. The fixture has no TBB, thus only the runs above prove the choice between the two | K3 |
| N3 | A user can select another layer or another count of threads, and nothing replaces it | The image sets the order only, and not `NUMBA_THREADING_LAYER` or `NUMBA_NUM_THREADS` | `check_environment` compares the exact list of variables | |
| N4 | With a CPU limit, the caller sets `NUMBA_NUM_THREADS` | The caller. This repository sets no CPU limit, thus here it is only a line of `ARCHITECTURE.md` | None here | K4, K8 |
| N5 | A person whose `Pool` hangs finds the cause and a way out | `README.md`, "Parallel loops of Numba in the images" | None. The ways out ran by hand | K1, K2, K5, X2 |

Access: the change has no data and no caller with rights.

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The variable in the published images | the digest of the image | `images.yml` | a new pin | until a consumer takes the new digest. An image with the old digest takes TBB first |
| The warm caches of the base | the CPU name and the source, not the layer | `warm-cache.py` | a new base | none: the caches that OpenMP made load with each layer |

### Concurrency

| Operations | Result |
| --- | --- |
| A fork after a parallel function was compiled or ran, and a parallel loop in the child | OpenMP stops the child. A `Pool` waits with no end, and a `ProcessPoolExecutor` stops with `BrokenProcessPool` |
| The same, and the worker makes the child | The child can hang with no text |
| Parallel loops on two threads of one process | Permitted with `omp` and `tbb`, not with `workqueue`, which is the last one |

Questions for the user: none. The user decided the order of the layers, and the owner of `NUMBA_NUM_THREADS` is accepted.
