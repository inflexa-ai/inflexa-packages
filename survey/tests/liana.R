suppressPackageStartupMessages(library(liana)); set.seed(1)
r <- show_resources(); stopifnot("Consensus"%in%r); o <- select_resource("Consensus")[[1]]; stopifnot(nrow(o)>1000); p <- readRDS(file.path(find.package("liana"),"testdata","input","testdata.rds")); l <- liana_wrap(p,method="natmi",resource="Consensus"); stopifnot(nrow(l)>0)
cat("OK\n")
