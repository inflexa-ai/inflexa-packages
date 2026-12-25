#!/usr/bin/env Rscript
# Smoke test for the Bioconductor `DiffBind` package (ChIP/ATAC differential
# binding).
#
# NO network and no truly-external files. A real DiffBind run needs peaksets +
# BAM files wired through a sample sheet, which is heavier than a smoke test
# should be; instead this validates the public API surface and the bundled example `DBA`
# object. Everything comes from DiffBind's own installation (its exported
# functions and its bundled data()); no user data is touched. Checks are
# STRUCTURAL (functions exist; the example object is a DBA with
# the expected accessors). Exits 0 only if every check passes, so it can be used
# as a pass/fail library validator:
#
#   Rscript DiffBind.R

if (!requireNamespace("DiffBind", quietly = TRUE)) {
  cat("FAIL: package 'DiffBind' is not installed\n")
  quit(save = "no", status = 1)
}

suppressPackageStartupMessages(library(DiffBind))
cat(sprintf("DiffBind version: %s\n", as.character(packageVersion("DiffBind"))))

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

run_test("core differential-binding API is exported", function() {
  stopifnot(is.function(DiffBind::dba))
  stopifnot(is.function(DiffBind::dba.count))
  stopifnot(is.function(DiffBind::dba.contrast))
  stopifnot(is.function(DiffBind::dba.analyze))
  stopifnot(is.function(DiffBind::dba.normalize))
  stopifnot(is.function(DiffBind::dba.report))
})

run_test("bundled example DBA object loads", function() {
  e <- new.env(parent = emptyenv())
  suppressWarnings(suppressMessages(
    data("tamoxifen_counts", package = "DiffBind", envir = e)
  ))
  stopifnot(exists("tamoxifen", envir = e, inherits = FALSE))
  obj <- get("tamoxifen", envir = e)
  stopifnot(inherits(obj, "DBA"))
  # A counted DBA carries a sample table; dba.show() returns one row per sample.
  info <- suppressMessages(dba.show(obj))
  stopifnot(is.data.frame(info))
  stopifnot(nrow(info) > 0L)
})

if (failures > 0L) {
  cat(sprintf("FAIL: %d test(s) failed\n", failures))
  quit(save = "no", status = 1)
}
cat("PASS: all DiffBind smoke tests passed\n")
