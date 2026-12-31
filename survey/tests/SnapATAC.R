suppressPackageStartupMessages(library(SnapATAC)); set.seed(1)
data(demo.sp); x <- makeBinary(demo.sp,mat="bmat"); x <- runDiffusionMaps(x,input.mat="bmat",num.eigs=10); stopifnot(nrow(x@smat@dmat)==nrow(demo.sp))
cat("OK\n")
