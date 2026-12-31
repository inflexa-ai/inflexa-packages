suppressPackageStartupMessages(library(graphite)); set.seed(1)
stopifnot(nrow(pathwayDatabases())>5); p <- tryCatch(pathways("hsapiens","kegg"),error=function(e) e); library(graph); e <- buildPathway("#1","t","hsapiens","kegg",data.frame(src_type="ENTREZID",src="672",dest_type="ENTREZID",dest="7157",direction="undirected",type="Binding")); stopifnot(numNodes(pathwayGraph(e))==2)
cat("OK\n")
