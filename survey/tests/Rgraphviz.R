suppressPackageStartupMessages(library(Rgraphviz)); set.seed(1)
g <- new("graphNEL",nodes=c("a","b"),edgemode="directed"); g <- addEdge("a","b",g); x <- agopen(g,"n"); stopifnot(length(AgNode(x))==2); png("a.png"); plot(g); dev.off()
cat("OK\n")
