suppressPackageStartupMessages(library(dbscan)); set.seed(1)
r <- dbscan(as.matrix(iris[,1:4]),eps=.5,minPts=5); stopifnot(max(r$cluster)==2)
cat("OK\n")
