suppressPackageStartupMessages(library(leiden)); set.seed(1)
a <- kronecker(diag(2),matrix(1,5,5)); diag(a) <- 0; r <- leiden(a); stopifnot(length(unique(r))==2, length(unique(r[1:5]))==1)
cat("OK\n")
