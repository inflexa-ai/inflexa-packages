suppressPackageStartupMessages(library(EBImage)); set.seed(1)
x <- readImage(system.file("images","nuclei.tif",package="EBImage")); y <- x[,,1]; l <- bwlabel(opening(y>otsu(y),makeBrush(5,"disc"))); stopifnot(max(l)>30)
cat("OK\n")
