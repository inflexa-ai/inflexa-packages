suppressPackageStartupMessages(library(flowWorkspace)); set.seed(1)
library(flowCore); data(GvHD); s <- GvHD[1:2]; g <- GatingSet(s); gs_pop_add(g,rectangleGate("FSC-H"=c(200,600),filterId="r")); recompute(g); st <- gs_pop_get_count_fast(g); stopifnot(all(st$Count>0))
cat("OK\n")
