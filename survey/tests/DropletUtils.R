suppressPackageStartupMessages(library(DropletUtils)); set.seed(1)
m <- DropletUtils:::simCounts(nempty=2000,nlarge=100,nsmall=100); dimnames(m) <- list(paste0("g",seq_len(nrow(m))),paste0("c",seq_len(ncol(m)))); e <- emptyDrops(m,niters=1000); stopifnot(sum(e$FDR<=.01,na.rm=TRUE)>=90); write10xCounts("d",m); stopifnot(ncol(read10xCounts("d"))==ncol(m))
cat("OK\n")
