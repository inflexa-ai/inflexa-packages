#!/usr/bin/env python3
"""Smoke test for the Python `infercnvpy` package.

Self-contained: the data is synthetic, and there is no network. The tumor cells have a gain of one
chromosome and a loss of another one, and the normal cells are the reference. `tl.infercnv` must
find the two, and nothing else.
"""
import importlib.metadata
import sys

try:
    import infercnvpy as cnv
except ImportError:
    print("FAIL: package 'infercnvpy' is not installed")
    sys.exit(1)

import anndata as ad
import matplotlib
import numpy as np
import pandas as pd
import scanpy as sc

matplotlib.use("Agg")

print(f"infercnvpy version: {importlib.metadata.version('infercnvpy')}")

failures = 0


def run_test(name, fn):
    global failures
    try:
        fn()
    except Exception as e:  # noqa: BLE001 - any failure is a test failure
        failures += 1
        print(f"  FAIL {name}: {type(e).__name__}: {e}")
    else:
        print(f"  ok   {name}")


CHROMOSOMES = ["chr1", "chr2", "chr3"]
GAINED = "chr2"
LOST = "chr3"
GENES = 300
CELLS = 60


def planted():
    """The first CELLS cells are normal, and the others are tumor cells."""
    rng = np.random.default_rng(0)
    chromosome = np.repeat(CHROMOSOMES, GENES)
    mean = np.tile(rng.gamma(4.0, 2.0, len(chromosome)), (2 * CELLS, 1))
    mean[CELLS:, chromosome == GAINED] *= 2
    mean[CELLS:, chromosome == LOST] /= 2
    start = np.tile(np.arange(GENES) * 10_000 + 1, len(CHROMOSOMES))
    adata = ad.AnnData(
        rng.poisson(mean).astype("float32"),
        obs=pd.DataFrame(
            {"cell_type": pd.Categorical(["normal"] * CELLS + ["tumor"] * CELLS)},
            index=[f"cell{i}" for i in range(2 * CELLS)],
        ),
        var=pd.DataFrame(
            {"chromosome": chromosome, "start": start, "end": start + 5_000},
            index=[f"gene{i}" for i in range(len(chromosome))],
        ),
    )
    sc.pp.normalize_total(adata, target_sum=1e4)
    sc.pp.log1p(adata)
    return adata


adata = planted()
cnv.tl.infercnv(
    adata,
    reference_key="cell_type",
    reference_cat="normal",
    window_size=50,
    step=5,
    n_jobs=2,
)


def test_finds_the_planted_changes():
    signal = adata.obsm["X_cnv"].toarray()
    begin = adata.uns["cnv"]["chr_pos"]
    assert list(begin) == CHROMOSOMES, begin
    ends = [*list(begin.values())[1:], signal.shape[1]]
    part = {c: slice(b, e) for (c, b), e in zip(begin.items(), ends)}
    tumor = {c: signal[CELLS:, part[c]].mean() for c in CHROMOSOMES}
    normal = {c: signal[:CELLS, part[c]].mean() for c in CHROMOSOMES}
    assert tumor[GAINED] > 0.1, tumor
    assert tumor[LOST] < -0.1, tumor
    assert abs(tumor["chr1"]) < 0.05, tumor
    assert all(abs(value) < 0.05 for value in normal.values()), normal


def test_score_is_higher_in_the_tumor_cells():
    cnv.tl.pca(adata)
    cnv.pp.neighbors(adata)
    cnv.tl.leiden(adata)
    cnv.tl.cnv_score(adata)
    score = adata.obs.groupby("cell_type", observed=True)["cnv_score"].mean()
    assert score["tumor"] > 2 * score["normal"], score.to_dict()


def test_heatmap_has_each_chromosome():
    axes = cnv.pl.chromosome_heatmap(adata, groupby="cell_type", show=False)
    texts = {t.get_text() for ax in axes.values() for t in [*ax.get_xticklabels(), *ax.texts]}
    assert set(CHROMOSOMES) <= texts, texts


run_test("tl.infercnv finds the planted gain and the planted loss", test_finds_the_planted_changes)
run_test("tl.cnv_score is higher in the tumor cells", test_score_is_higher_in_the_tumor_cells)
run_test("pl.chromosome_heatmap draws each chromosome", test_heatmap_has_each_chromosome)

if failures == 0:
    print("PASS: all infercnvpy smoke tests passed")
else:
    print(f"FAIL: {failures} test(s) failed")
    sys.exit(1)
