#!/usr/bin/env Rscript
# Smoke test for the Bioconductor `Rsamtools` package.
#
# NO network and no truly-external files: it reads only the example BAM/FASTA
# that ship INSIDE Rsamtools' own installation (via system.file(..., package=
# "Rsamtools")), which are part of the package, not user data. Checks are
# STRUCTURAL (class, header targets, a positive record count) with no numeric
# tolerance needed. Exits 0 only if every check passes, so it can be used as a
# pass/fail library validator:
#
#   Rscript Rsamtools.R

if (!requireNamespace("Rsamtools", quietly = TRUE)) {
  cat("FAIL: package 'Rsamtools' is not installed\n")
  quit(save = "no", status = 1)
}

suppressPackageStartupMessages(library(Rsamtools))
cat(sprintf("Rsamtools version: %s\n", as.character(packageVersion("Rsamtools"))))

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

# Package-bundled example alignment (ships inside Rsamtools/extdata).
bam_path <- system.file("extdata", "ex1.bam", package = "Rsamtools")

run_test("bundled example BAM is present", function() {
  stopifnot(nzchar(bam_path), file.exists(bam_path))
})

run_test("BamFile opens the alignment", function() {
  bf <- BamFile(bam_path)
  stopifnot(inherits(bf, "BamFile"))
  stopifnot(identical(normalizePath(path(bf)), normalizePath(bam_path)))
})

run_test("countBam reports a positive record count", function() {
  cb <- countBam(bam_path)
  stopifnot(is.data.frame(cb))
  stopifnot("records" %in% colnames(cb))
  stopifnot(sum(cb$records) > 0)
})

run_test("scanBamHeader exposes reference targets", function() {
  hdr <- scanBamHeader(bam_path)
  # scanBamHeader(files) returns one entry per file. Each entry holds the
  # `targets` vector and the `text` lines, thus the check reads entry one.
  stopifnot(is.list(hdr), length(hdr) == 1L)
  h1 <- hdr[[1]]
  stopifnot(is.list(h1), "targets" %in% names(h1))
  targets <- h1$targets
  stopifnot(length(targets) > 0L)
  # Target lengths are named positive integers.
  stopifnot(!is.null(names(targets)), all(targets > 0))
})

run_test("idxstatsBam summarises per-reference counts", function() {
  st <- idxstatsBam(bam_path)
  stopifnot(is.data.frame(st))
  stopifnot(all(c("seqnames", "seqlength", "mapped", "unmapped") %in% colnames(st)))
  stopifnot(nrow(st) > 0L)
})

run_test("FaFile/scanFa reads the bundled FASTA", function() {
  fa_path <- system.file("extdata", "ce2dict1.fa", package = "Rsamtools")
  seqs <- scanFa(FaFile(fa_path))
  stopifnot(inherits(seqs, "DNAStringSet"))
  stopifnot(length(seqs) > 0L)
})

if (failures > 0L) {
  cat(sprintf("FAIL: %d test(s) failed\n", failures))
  quit(save = "no", status = 1)
}
cat("PASS: all Rsamtools smoke tests passed\n")
