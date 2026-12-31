suppressPackageStartupMessages(library(TCGAbiolinks)); set.seed(1)
m <- matrix(rpois(200*20,100),200,dimnames=list(paste0("g",1:200),paste0("s",1:20))); m[1:10,11:20] <- m[1:10,11:20]*8L; d <- TCGAanalyze_DEA(m[,1:10],m[,11:20],Cond1type="N",Cond2type="T",fdr.cut=.01,logFC.cut=1,method="glmLRT"); stopifnot(nrow(d)>=8,nrow(d)<=15)
cat("OK\n")
