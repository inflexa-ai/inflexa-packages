#!/usr/bin/env Rscript
# Smoke test for the R `methylclock` package.
#
# Fully self-contained: no input files, NO network. methylclock computes
# epigenetic ("DNA-methylation") age from a beta matrix using published clocks
# (Horvath, Hannum, ...). This test is deliberately MODEST: a real age
# computation needs a real beta matrix with the CpG probes of a clock, so we assert the package loads and its core API surface is present.
# Exits 0 only if every check passes, so it works as a pass/fail validator:
#
#   Rscript methylclock.R

if (!requireNamespace("methylclock", quietly = TRUE)) {
  cat("FAIL: package 'methylclock' is not installed\n")
  quit(save = "no", status = 1)
}

suppressPackageStartupMessages(library(methylclock))
cat(sprintf("methylclock version: %s\n", as.character(packageVersion("methylclock"))))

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

run_test("DNAmAge is an exported function", function() {
  stopifnot(is.function(methylclock::DNAmAge))
})

run_test("clock_list gives the clocks of the package", function() {
  clocks <- methylclock::clock_list()
  stopifnot(NROW(clocks) > 0L, any(grepl("horvath", unlist(clocks), ignore.case = TRUE)))
})

if (failures > 0L) {
  cat(sprintf("FAIL: %d test(s) failed\n", failures))
  quit(save = "no", status = 1)
}
cat("PASS: all methylclock smoke tests passed\n")
