suppressPackageStartupMessages({library(Seurat); library(DoubletFinder)}); set.seed(1); m <- matrix(rpois(500*300,1),500,dimnames=list(paste0("g",1:500),paste0("c",1:300))); m[1:50,1:150] <- rpois(50*150,8); m[51:100,151:300] <- rpois(50*150,8)
s <- CreateSeuratObject(as(m,"dgCMatrix")); s <- NormalizeData(s,verbose=F) |> FindVariableFeatures(verbose=F,nfeatures=200) |> ScaleData(verbose=F) |> RunPCA(npcs=10,verbose=F)
s <- doubletFinder(s, PCs=1:5, pN=0.25, pK=0.05, nExp=20, sct=FALSE); k <- grep("DF.class",colnames(s@meta.data)); stopifnot(sum(s@meta.data[[k]]=="Doublet")==20); cat("OK\n")
