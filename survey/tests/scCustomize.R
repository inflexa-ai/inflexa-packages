suppressPackageStartupMessages(library(scCustomize)); set.seed(1)
library(Seurat); m <- matrix(rpois(300*200,1),300,dimnames=list(c("MT-CO1","MT-ND1",paste0("G",3:300)),paste0("c",1:200))); m[3:40,1:100] <- rpois(38*100,8); m[41:80,101:200] <- rpois(40*100,8); s <- CreateSeuratObject(as(m,"dgCMatrix")); s$grp <- rep(c("A","B"),each=100); Idents(s) <- "grp"; s <- NormalizeData(s,verbose=FALSE)|>FindVariableFeatures(nfeatures=100,verbose=FALSE)|>ScaleData(features=rownames(m),verbose=FALSE)|>RunPCA(npcs=10,verbose=FALSE)
s <- Add_Mito_Ribo(s,species="human"); stopifnot("percent_mito" %in% colnames(s[[]])); p <- DotPlot_scCustom(s,features=c("G5","G50")); ggplot2::ggsave("a.png",p,width=4,height=4); stopifnot(file.size("a.png")>1000)
cat("OK\n")
