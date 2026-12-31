suppressPackageStartupMessages(library(SCENIC)); set.seed(1)
data(list="motifAnnotations_hgnc_v9",package="RcisTarget"); m <- matrix(rpois(100*50,2),100,dimnames=list(paste0("g",1:100),paste0("c",1:50))); a <- AUCell::AUCell_run(m,list(r=paste0("g",1:20)),aucMaxRank=20); r <- calcRSS(a,rep(c("x","y"),each=25)); stopifnot(dim(r)==c(1,2))
cat("OK\n")
