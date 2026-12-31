suppressPackageStartupMessages(library(terra)); set.seed(1)
r <- rast(nrows=10,ncols=10,vals=1:100); f <- "a.tif"; writeRaster(r,f); s <- aggregate(rast(f),2); stopifnot(ncell(s)==25, abs(global(s,"mean")[[1]]-50.5)<1e-9)
cat("OK\n")
