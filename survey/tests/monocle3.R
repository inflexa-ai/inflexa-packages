suppressPackageStartupMessages(library(monocle3)); set.seed(1)
m <- matrix(rpois(300*200,1),300,dimnames=list(paste0("g",1:300),paste0("c",1:200))); m[1:40,1:100] <- rpois(4000,9); c <- new_cell_data_set(as(m,"dgCMatrix"),gene_metadata=data.frame(gene_short_name=rownames(m),row.names=rownames(m))); c <- preprocess_cds(c,num_dim=10); c <- reduce_dimension(c); c <- cluster_cells(c); c <- learn_graph(c,use_partition=FALSE,verbose=FALSE); stopifnot(length(clusters(c))==200)
cat("OK\n")
