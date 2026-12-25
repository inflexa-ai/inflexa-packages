#!/usr/bin/env Rscript
# Smoke test for the R `CytoNorm` package.
#
# Fully self-contained: no input files, NO network. CytoNorm is a CyTOF/flow
# batch-normalization method (FlowSOM clustering + per-cluster quantile
# normalization). This test stays MODEST: it (1) asserts the key train/normalize
# entry points are exported functions, (2) builds a synthetic two-batch
# flowCore::flowSet (with a planted per-batch shift) and checks its shape, then
# (3) runs a QuantileNorm.train -> QuantileNorm.normalize
# round-trip and asserts the normalized
# output keeps its dims and that the between-batch mean gap SHRINKS. Checks are
# STRUCTURAL/tolerance (object shape, dims, an inequality on the batch gap)
# rather than numeric equality on random data. Exits 0 only if every check
# passes, so it can be used as a pass/fail library validator:
#
#   Rscript CytoNorm.R
#
# Install (GitHub-hosted, not on CRAN/Bioconductor):
#   remotes::install_github("saeyslab/CytoNorm")

if (!requireNamespace("CytoNorm", quietly = TRUE)) {
  cat("FAIL: package 'CytoNorm' is not installed\n")
  quit(save = "no", status = 1)
}

suppressPackageStartupMessages(library(CytoNorm))
cat(sprintf("CytoNorm version: %s\n", as.character(packageVersion("CytoNorm"))))

failures <- 0L
run_test <- function(name, fn) {
  result <- tryCatch({
    fn()
    "ok"
  }, error = function(e) conditionMessage(e))
  if (identical(result, "ok")) {
    cat(sprintf("  ok   %s\n", name))
  } else {
    failures <<- failures + 1L
    cat(sprintf("  FAIL %s: %s\n", name, result))
  }
}

# ---- synthetic two-batch data --------------------------------------------
# Two batches of 2000 cells x 5 markers. Batch 2 carries a planted +2 shift on
# every marker (the "batch effect" quantile normalization should remove). Values
# are already on a modest scale, so no transformList is needed.
set.seed(1)
markers <- paste0("M", 1:5)
n_cells <- 2000L
mat_b1 <- matrix(rnorm(n_cells * length(markers), mean = 0, sd = 1),
                 ncol = length(markers), dimnames = list(NULL, markers))
mat_b2 <- matrix(rnorm(n_cells * length(markers), mean = 2, sd = 1),
                 ncol = length(markers), dimnames = list(NULL, markers))

# Uncorrected between-batch mean gap (planted ~2 on each marker).
gap_before <- mean(abs(colMeans(mat_b1) - colMeans(mat_b2)))

# One flowFrame per batch -> a 2-sample flowSet, one label per sample.
synthetic_flowset <- function() {
  ff1 <- flowCore::flowFrame(mat_b1)
  ff2 <- flowCore::flowFrame(mat_b2)
  fs <- flowCore::flowSet(ff1, ff2)
  flowCore::sampleNames(fs) <- c("batch1", "batch2")
  fs
}

quantile_roundtrip <- function() {
  dir <- tempfile("cytonorm-smoke-")
  dir.create(dir)
  on.exit(unlink(dir, recursive = TRUE), add = TRUE)
  files <- file.path(dir, c("batch1.fcs", "batch2.fcs"))
  fs <- synthetic_flowset()
  for (i in 1:2) flowCore::write.FCS(fs[[i]], files[[i]])
  labels <- c("batch1", "batch2")   # one batch label per file/sample

  model <- QuantileNorm.train(
    files = files, labels = labels, channels = markers,
    transformList = NULL, nQ = 101, goal = "mean")
  QuantileNorm.normalize(
    model = model, files = files, labels = labels,
    transformList = NULL, transformList.reverse = NULL,
    outputDir = dir, prefix = "Norm_")

  written <- file.path(dir, paste0("Norm_", basename(files)))
  normed <- flowCore::read.flowSet(files = written)
  after1 <- flowCore::exprs(normed[[1]])[, markers, drop = FALSE]
  after2 <- flowCore::exprs(normed[[2]])[, markers, drop = FALSE]
  list(
    n = n_cells,
    after1 = after1,
    after2 = after2,
    gap_after = mean(abs(colMeans(after1) - colMeans(after2)))
  )
}

run_test("train/normalize entry points are exported functions", function() {
  stopifnot(is.function(CytoNorm.train))
  stopifnot(is.function(CytoNorm.normalize))
  stopifnot(is.function(QuantileNorm.train))
  stopifnot(is.function(QuantileNorm.normalize))
})

run_test("synthetic 2-batch flowSet has the expected shape", function() {
  stopifnot(requireNamespace("flowCore", quietly = TRUE))
  fs <- synthetic_flowset()
  stopifnot(is(fs, "flowSet"))
  stopifnot(length(fs) == 2L)                       # two batches
  stopifnot(all(markers %in% flowCore::colnames(fs)))
  stopifnot(nrow(flowCore::exprs(fs[[1]])) == n_cells)
  stopifnot(nrow(flowCore::exprs(fs[[2]])) == n_cells)
})

run_test("QuantileNorm round-trip: dims preserved & batch gap shrinks", function() {
  res <- suppressWarnings(suppressMessages(quantile_roundtrip()))
  stopifnot(nrow(res$after1) == res$n, nrow(res$after2) == res$n)
  stopifnot(all(is.finite(res$after1)), all(is.finite(res$after2)))
  stopifnot(res$gap_after < gap_before / 10)
})

if (failures > 0L) {
  cat(sprintf("FAIL: %d test(s) failed\n", failures))
  quit(save = "no", status = 1)
}
cat("PASS: all CytoNorm smoke tests passed\n")
