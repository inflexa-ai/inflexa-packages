#!/usr/bin/env Rscript
# Smoke test for the R `missMethyl` package.
#
# Fully self-contained: no input files, NO network. missMethyl provides GO/GSEA
# enrichment for methylation arrays (`gometh`/`gsameth`) and SWAN normalization.
# This test is deliberately MODEST: the load-bearing enrichment and
# normalization paths need real probe ids and array intensities, so
# we assert the package loads and its core API surface is present. Exits 0 only
# if every check passes, so it works as a pass/fail validator:
#
#   Rscript missMethyl.R

if (!requireNamespace("missMethyl", quietly = TRUE)) {
  cat("FAIL: package 'missMethyl' is not installed\n")
  quit(save = "no", status = 1)
}

suppressPackageStartupMessages(library(missMethyl))
cat(sprintf("missMethyl version: %s\n", as.character(packageVersion("missMethyl"))))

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

run_test("gometh is an exported function", function() {
  stopifnot(is.function(missMethyl::gometh))
})

run_test("gsameth is an exported function", function() {
  stopifnot(is.function(missMethyl::gsameth))
})

run_test("SWAN is an exported function/generic", function() {
  # SWAN is exported as an S4 generic in recent versions; both is.function and
  # existsMethod-style dispatch resolve `SWAN` — treat either as present.
  stopifnot(is.function(missMethyl::SWAN) ||
              methods::existsFunction("SWAN", where = asNamespace("missMethyl")))
})

run_test("getMappedEntrezIDs is an exported function", function() {
  stopifnot(is.function(missMethyl::getMappedEntrezIDs))
})

run_test("gometh takes the type of the array", function() {
  stopifnot("array.type" %in% names(formals(missMethyl::gometh)))
})

if (failures > 0L) {
  cat(sprintf("FAIL: %d test(s) failed\n", failures))
  quit(save = "no", status = 1)
}
cat("PASS: all missMethyl smoke tests passed\n")
