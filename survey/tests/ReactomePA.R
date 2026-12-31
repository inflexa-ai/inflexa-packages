suppressPackageStartupMessages(library(ReactomePA)); set.seed(1)
g <- c("672","675","5888","7157","472","545","5890","5889","580","83990"); r <- enrichPathway(g,pvalueCutoff=.05); stopifnot(any(grepl("Homolog|DNA",as.data.frame(r)$Description)))
cat("OK\n")
