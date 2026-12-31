suppressPackageStartupMessages(library(AUCell)); set.seed(1)
m <- matrix(rpois(500*50,2),500,dimnames=list(paste0("g",1:500),paste0("c",1:50))); m[1:20,1:25] <- 30; a <- AUCell_run(m,list(s=paste0("g",1:20)),aucMaxRank=50); v <- getAUC(a)[1,]; stopifnot(min(v[1:25])>max(v[26:50]))
cat("OK\n")
