suppressPackageStartupMessages(library(Giotto)); set.seed(1)
m <- matrix(rpois(100*60,3),100,dimnames=list(paste0("g",1:100),paste0("c",1:60))); xy <- data.frame(sdimx=runif(60),sdimy=runif(60),cell_ID=colnames(m)); i <- createGiottoInstructions(python_path=NULL,show_plot=FALSE,save_plot=FALSE); g <- createGiottoObject(m,spatial_locs=xy,instructions=i); g <- normalizeGiotto(g,verbose=FALSE); g <- createSpatialDelaunayNetwork(g); stopifnot(nrow(pDataDT(g))==60)
cat("OK\n")
