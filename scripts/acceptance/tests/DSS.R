#!/usr/bin/env Rscript
# Smoke test for the R `DSS` package.
#
# Fully self-contained: no input files, NO network. DSS calls differentially
# methylated loci (DML) and regions (DMR) from a `bsseq::BSseq` object. We build
# a synthetic two-group BSseq (mirroring the dmrseq build: one chromosome of CpG
# loci with methylation + coverage matrices and a planted differential block),
# run `DMLtest`, then `callDML`/`callDMR`. Exits 0 only if every check passes, so
# it works as a pass/fail validator:
#
#   Rscript DSS.R

if (!requireNamespace("DSS", quietly = TRUE)) {
  cat("FAIL: package 'DSS' is not installed\n")
  quit(save = "no", status = 1)
}

suppressPackageStartupMessages(library(DSS))
cat(sprintf("DSS version: %s\n", as.character(packageVersion("DSS"))))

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

# Deterministic synthetic BSseq with a planted differential block (mirrors the
# dmrseq build). Coverage is positive at every locus/sample.
nLoci <- 400L
nPerGroup <- 3L
sampleIds <- sprintf("S%02d", seq_len(2L * nPerGroup))
group1 <- sampleIds[seq_len(nPerGroup)]                       # "A"
group2 <- sampleIds[nPerGroup + seq_len(nPerGroup)]           # "B"

build_bs <- function() {
  set.seed(3)
  nSample <- 2L * nPerGroup
  condition <- factor(rep(c("A", "B"), each = nPerGroup))

  pos <- sort(sample.int(1e6L, nLoci))  # unique, strictly increasing positions
  cov <- matrix(sample(10:30, nLoci * nSample, replace = TRUE),
                nrow = nLoci, ncol = nSample)

  prob <- matrix(0.5, nrow = nLoci, ncol = nSample)
  block <- 150:200
  prob[block, condition == "B"] <- 0.85
  prob[block, condition == "A"] <- 0.15
  meth <- matrix(rbinom(nLoci * nSample, size = as.vector(cov), prob = as.vector(prob)),
                 nrow = nLoci, ncol = nSample)

  bsseq::BSseq(chr = rep("chr1", nLoci), pos = pos,
               M = meth, Cov = cov, sampleNames = sampleIds)
}

run_test("DMLtest, callDML and callDMR are exported functions", function() {
  stopifnot(is.function(DSS::DMLtest))
  stopifnot(is.function(DSS::callDML))
  stopifnot(is.function(DSS::callDMR))
})

run_test("synthetic BSseq object is constructible with the expected shape", function() {
  bs <- build_bs()
  stopifnot(methods::is(bs, "BSseq"))
  stopifnot(nrow(bs) == nLoci, ncol(bs) == 2L * nPerGroup)
  stopifnot(all(c(group1, group2) %in% bsseq::sampleNames(bs)))
})

run_test("DMLtest -> callDML and callDMR find the planted block", function() {
  bs <- build_bs()
  dml <- NULL
  invisible(utils::capture.output(suppressWarnings(suppressMessages(
    dml <- DSS::DMLtest(bs, group1 = group1, group2 = group2)))))
  stopifnot(is.data.frame(dml), nrow(dml) > 0L)
  stopifnot(c("chr", "pos", "stat", "pval") %in% names(dml))

  block <- GenomicRanges::start(bs)[150:200]
  calls <- suppressWarnings(suppressMessages(DSS::callDML(dml)))
  stopifnot(is.data.frame(calls), mean(calls$pos %in% block) > 0.9, mean(block %in% calls$pos) > 0.5)

  # The loci are far from each other, thus the default `dis.merge` makes no region.
  dmr <- suppressWarnings(suppressMessages(DSS::callDMR(dml, dis.merge = 1e4, minlen = 1)))
  stopifnot(is.data.frame(dmr), nrow(dmr) > 0L, any(dmr$start <= max(block) & dmr$end >= min(block)))
})

if (failures > 0L) {
  cat(sprintf("FAIL: %d test(s) failed\n", failures))
  quit(save = "no", status = 1)
}
cat("PASS: all DSS smoke tests passed\n")
