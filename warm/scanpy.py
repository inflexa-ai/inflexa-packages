#!/usr/bin/env python3
"""The warm workload of scanpy.

numba compiles at the first call, and it keys each cache entry on the type
signature of that call. Thus this script calls the entry points that a first
single-cell analysis reaches. An import prepares no entry.

Some kernels that take a sparse matrix write on each run, and no run loads them,
for example `_normalize_csr` of scanpy: they key on a numba type that a `type()`
call makes at import. The recorded entries leave them out, and a sandbox compiles
them itself.

The workload reads no file, and it writes none. The fixture duplicates across
the warm scripts on purpose: each script is one standalone workload.
"""

import anndata as ad
import numpy as np
import pandas as pd
import scipy.sparse as sp
import scanpy as sc

N_NEIGHBORS = 15


def make_counts(n_cells: int, n_genes: int) -> ad.AnnData:
    """Make the counts matrix that one analysis runs on."""
    rng = np.random.default_rng(0)
    counts = rng.poisson(0.4, size=(n_cells, n_genes)).astype(np.float32)
    # A compressed sparse row matrix of float32: the shape that a droplet
    # experiment gives. numba keys an entry on this type, thus a float64
    # matrix prepares an entry that no analysis loads.
    adata = ad.AnnData(sp.csr_matrix(counts))
    adata.obs_names = [f"cell{i}" for i in range(n_cells)]
    adata.var_names = [f"MT-{i}" if i < 10 else f"GENE{i}" for i in range(n_genes)]
    adata.var["mt"] = adata.var_names.str.startswith("MT-")
    adata.obs["group"] = pd.Categorical(["treated" if i % 2 else "control" for i in range(n_cells)])
    adata.layers["counts"] = adata.X.copy()
    return adata


def analyze(n_cells: int, n_genes: int, n_hvg: int, n_pcs: int) -> None:
    adata = make_counts(n_cells, n_genes)
    # The QC step compiles the segment-proportion kernel of the sparse matrix.
    sc.pp.calculate_qc_metrics(adata, qc_vars=["mt"], log1p=False, inplace=True)
    # The seurat_v3 flavor compiles a kernel of its own, against raw counts.
    sc.pp.highly_variable_genes(adata, flavor="seurat_v3", n_top_genes=n_hvg, layer="counts")
    sc.pp.normalize_total(adata, target_sum=1e4)
    sc.pp.log1p(adata)
    adata = adata[:, adata.var["highly_variable"]].copy()
    # The markers of the sparse matrix and of the scaled matrix below have other types.
    sc.tl.rank_genes_groups(adata, groupby="group", method="wilcoxon")
    sc.tl.rank_genes_groups(adata, groupby="group", method="t-test")
    sc.tl.score_genes(adata, list(adata.var_names[:20]))
    # The scale step densifies as float64 inside, and that route decides the
    # type of this entry and of the marker entry below.
    sc.pp.scale(adata, max_value=10)
    sc.pp.pca(adata, n_comps=n_pcs)
    # The largest part of the prepared cache: pynndescent compiles about 25
    # kernels here, and umap compiles its distance kernel at this import. The
    # transformer is explicit, because scanpy uses another one below 8192 cells.
    sc.pp.neighbors(adata, n_neighbors=N_NEIGHBORS, transformer="pynndescent")
    sc.tl.umap(adata)
    # Wilcoxon compiles the rank kernel on a dense block of the matrix.
    sc.tl.rank_genes_groups(adata, groupby="group", method="wilcoxon")
    print(f"[warm] scanpy: {adata.shape[0]} cells, {adata.shape[1]} genes")


def main() -> None:
    analyze(n_cells=600, n_genes=600, n_hvg=200, n_pcs=20)
    # pynndescent uses other kernels when the PCA matrix has more than 1 MiB, and
    # the rank kernel gets another type when the matrix has more than 10,000,000
    # values. This analysis is above the two limits, and the first one is below.
    analyze(n_cells=6000, n_genes=3000, n_hvg=2000, n_pcs=50)


if __name__ == "__main__":
    main()
