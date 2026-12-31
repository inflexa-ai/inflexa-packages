suppressPackageStartupMessages(library(scTenifoldKnk)); set.seed(1)
m <- matrix(rnbinom(100*200,20,.98),100,dimnames=list(paste0("ng",1:100),paste0("c",1:200))); m[90:100,] <- m[90:100,]+matrix(rnbinom(11*200,20,.5),11); r <- scTenifoldKnk(m,gKO="ng95",qc=FALSE,nc_nNet=2,nc_nCells=80,td_K=2,nCores=1); stopifnot("ng95" %in% r$diffRegulation$gene[1:10])
cat("OK\n")
