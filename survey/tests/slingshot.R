suppressPackageStartupMessages(library(slingshot)); set.seed(1)
data(slingshotExample); s <- slingshot(slingshotExample$rd,slingshotExample$cl); stopifnot(length(slingLineages(s))==2,ncol(slingPseudotime(s))==2)
cat("OK\n")
