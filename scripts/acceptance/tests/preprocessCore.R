#!/usr/bin/env Rscript
# Smoke test for the R `preprocessCore` (Bioconductor) package.
#
# No input files and no network. The package does its work in threads, also when R_THREADS is not
# set, thus a load of the package shows nothing: each check calls a function that starts a thread.

if (!requireNamespace("preprocessCore", quietly = TRUE)) {
  cat("FAIL: package 'preprocessCore' is not installed\n")
  quit(save = "no", status = 1)
}

suppressPackageStartupMessages(library(preprocessCore))
cat(sprintf("preprocessCore version: %s\n", as.character(packageVersion("preprocessCore"))))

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

# The rows of the sorted columns have the means 1.5, 2.5, 4, and 6.5.
x <- cbind(c(5, 2, 3, 4), c(4, 1, 8, 2))
means <- c(1.5, 2.5, 4, 6.5)
normalized <- cbind(c(6.5, 1.5, 2.5, 4), c(4, 1.5, 6.5, 2.5))
target <- c(10, 20, 40, 80)

# Values of preprocessCore 1.76.0, equal on linux-64 and linux-aarch64.
signal <- matrix(50 + qexp(ppoints(4000), 0.01)[order(sin(1:4000))], ncol = 4)
corrected_rows <- rbind(
  c(356.0250540955, 102.4247890114, 13.0456730860, 18.3407194036),
  c(152.3368613694, 177.6021318408, 37.2968504808, 3.1734097436)
)
corrected_means <- c(93.6335688839, 94.3664676880, 93.7899024134, 94.0350873125)
# For each group of `probes`: the estimates of the columns, then the scale.
plm_fits <- cbind(
  a = c(25.6702033784, 18.8, 26.3843003866, 4.1010118086),
  b = c(33.8524741051, 20.75, 32.2411362160, 22.6027696190)
)

# Two summaries differ in at least one group, thus a mix-up of two functions shows. Group b has an even count of rows,
# because the median of the logarithms and the logarithm of the median are equal for an odd count.
probes <- matrix(c(
  8, 9, 14, 30, 70, 21, 5, 90, 33,
  2, 7, 9, 11, 65, 40, 12, 3, 28,
  5, 6, 20, 21, 80, 17, 60, 44, 9
), ncol = 3)
groups <- rep(c("a", "b"), c(5, 4))
biweight <- function(v) {
  u <- (v - median(v)) / (5 * median(abs(v - median(v))) + 1e-4)
  w <- ifelse(abs(u) < 1, (1 - u^2)^2, 0)
  sum(w * v) / sum(w)
}
polish <- function(m) {
  fit <- medpolish(m, trace.iter = FALSE)
  fit$overall + fit$col
}
summaries <- list(
  subColSummarizeAvg = colMeans,
  subColSummarizeAvgLog = function(m) colMeans(log2(m)),
  subColSummarizeLogAvg = function(m) log2(colMeans(m)),
  subColSummarizeBiweight = function(m) apply(m, 2, biweight),
  subColSummarizeBiweightLog = function(m) apply(log2(m), 2, biweight),
  subColSummarizeMedian = function(m) apply(m, 2, median),
  subColSummarizeMedianLog = function(m) apply(log2(m), 2, median),
  subColSummarizeLogMedian = function(m) log2(apply(m, 2, median)),
  subColSummarizeMedianpolish = polish,
  subColSummarizeMedianpolishLog = function(m) polish(log2(m))
)

for (threads in c("1", "4")) {
  Sys.setenv(R_THREADS = threads)
  check <- function(name, fn) run_test(sprintf("%s with R_THREADS=%s", name, threads), fn)

  check("normalize.quantiles gives each column the same distribution", function() {
    stopifnot(all.equal(normalize.quantiles(x), normalized))
  })
  check("normalize.quantiles.determine.target gives the means", function() {
    stopifnot(all.equal(as.vector(normalize.quantiles.determine.target(x)), means))
  })
  check("normalize.quantiles.determine.target takes the rows of a subset", function() {
    result <- normalize.quantiles.determine.target(x, subset = c(1, 1, 1, 0))
    expected <- rowMeans(apply(x[1:3, ], 2, quantile, probs = 0:3 / 3))
    stopifnot(all.equal(as.vector(result), as.vector(expected)))
  })
  check("normalize.quantiles.use.target gives the target to each column", function() {
    expected <- apply(x, 2, function(v) target[rank(v)])
    stopifnot(all.equal(normalize.quantiles.use.target(x, target), expected))
  })
  check("normalize.quantiles.use.target takes the rows of a subset", function() {
    expected <- apply(x, 2, function(v) quantile(target, approx(sort(v[1:3]), 0:2 / 2, v)$y, names = FALSE))
    stopifnot(all.equal(normalize.quantiles.use.target(x, target, subset = c(1, 1, 1, 0)), expected))
  })
  check("rma.background.correct gives the known values", function() {
    corrected <- rma.background.correct(signal)
    stopifnot(all.equal(corrected[1:2, ], corrected_rows, tolerance = 1e-6))
    stopifnot(all.equal(colMeans(corrected), corrected_means, tolerance = 1e-6))
  })
  for (name in names(summaries)) {
    check(paste(name, "summarizes each group"), function() {
      expected <- t(sapply(split(seq_along(groups), groups), function(rows) {
        summaries[[name]](probes[rows, ])
      }))
      stopifnot(all.equal(getExportedValue("preprocessCore", name)(probes, groups), expected))
    })
  }
  check("subrcModelMedianPolish fits each group", function() {
    expected <- lapply(split(seq_along(groups), groups), function(rows) {
      fit <- medpolish(probes[rows, ], trace.iter = FALSE)
      c(fit$overall + fit$col, fit$row)
    })
    stopifnot(all.equal(lapply(subrcModelMedianPolish(probes, groups), `[[`, "Estimates"), expected))
  })
  check("subrcModelPLM fits each group", function() {
    fitted <- sapply(subrcModelPLM(probes, groups), function(model) c(model$Estimates[1:3], model$Scale))
    stopifnot(all.equal(fitted, plm_fits, tolerance = 1e-6))
  })
}

if (failures > 0L) {
  cat(sprintf("FAIL: %d test(s) failed\n", failures))
  quit(save = "no", status = 1)
}
cat("PASS: all preprocessCore smoke tests passed\n")
