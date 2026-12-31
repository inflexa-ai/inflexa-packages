suppressPackageStartupMessages(library(oligo)); set.seed(1)
m <- matrix(rexp(1000*4,.01),1000); n <- normalize(m,method="quantile"); b <- basicRMA(n,rep(paste0("p",1:100),each=10),normalize=FALSE,background=TRUE); stopifnot(dim(b)==c(100,4),!anyNA(b))
cat("OK\n")
