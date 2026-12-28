suppressMessages(library(affy)); library(preprocessCore)
set.seed(3); n <- 22000L; m <- matrix(50 + rexp(4 * n, .01), n); sets <- rep(sprintf("s%05d", seq_len(n / 11)), each = 11)
index <- split(0:(n - 1L), sets)
for (t in c("1", "4")) { Sys.setenv(R_THREADS = t)
  got <- .Call("rma_c_complete_copy", m, index, length(index), TRUE, TRUE, 2L, FALSE, PACKAGE = "affy")
  want <- subColSummarizeMedianpolishLog(normalize.quantiles(rma.background.correct(m)), sets)
  stopifnot(identical(dim(got), c(length(index), 4L)), all.equal(unname(got), unname(want), tolerance = 1e-9)) }
cat("affy", dirname(find.package("affy")), "preprocessCore", dirname(find.package("preprocessCore")), dim(got), head(got[1, ]), "\nPASS\n")
