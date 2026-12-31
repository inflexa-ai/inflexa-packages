suppressPackageStartupMessages({library(topGO); library(org.Hs.eg.db)}); go <- as.list(org.Hs.egGO2ALLEGS[c("GO:0006281","GO:0008283","GO:0006955")])
all <- unique(unlist(go)); u <- setNames(factor(as.integer(all %in% go[["GO:0006281"]])), all)
o <- suppressMessages(new("topGOdata", ontology="BP", allGenes=u, annot=annFUN.org, mapping="org.Hs.eg.db", nodeSize=50))
r <- suppressMessages(runTest(o, algorithm="classic", statistic="fisher")); t <- GenTable(o, p=r, topNodes=10); stopifnot("GO:0006281" %in% t$GO.ID); cat("OK\n")
