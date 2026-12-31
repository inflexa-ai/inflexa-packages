suppressPackageStartupMessages(library(sceasy)); set.seed(1)
library(Seurat); m <- matrix(rpois(300*200,1),300,dimnames=list(c("MT-CO1","MT-ND1",paste0("G",3:300)),paste0("c",1:200))); m[3:40,1:100] <- rpois(38*100,8); m[41:80,101:200] <- rpois(40*100,8); s <- CreateSeuratObject(as(m,"dgCMatrix")); s$grp <- rep(c("A","B"),each=100); Idents(s) <- "grp"; s <- NormalizeData(s,verbose=FALSE)|>FindVariableFeatures(nfeatures=100,verbose=FALSE)|>ScaleData(features=rownames(m),verbose=FALSE)|>RunPCA(npcs=10,verbose=FALSE)
convertFormat(s[["RNA"]]|>(\(a) {o <- s; o[["RNA"]] <- as(o[["RNA"]],"Assay"); o})(),from="seurat",to="anndata",outFile="a.h5ad"); stopifnot(file.size("a.h5ad")>1000)
cat("OK\n")
