suppressPackageStartupMessages(library(KEGGgraph)); set.seed(1)
f <- system.file("extdata/hsa04010.xml",package="KEGGgraph"); g <- parseKGML2Graph(f,expandGenes=TRUE); stopifnot(length(graph::nodes(g))>200)
cat("OK\n")
