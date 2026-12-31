suppressPackageStartupMessages(library(BPCells)); set.seed(1)
m <- as(Matrix::rsparsematrix(200,100,.1,rand.x=function(n) rpois(n,5)+1),"dgCMatrix"); d <- write_matrix_dir(as(m,"IterableMatrix"),"x"); stopifnot(all.equal(as.numeric(rowSums(d)),as.numeric(Matrix::rowSums(m)))); s <- svds(d,k=3); stopifnot(length(s$d)==3)
cat("OK\n")
