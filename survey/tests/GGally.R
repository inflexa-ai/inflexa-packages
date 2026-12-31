suppressPackageStartupMessages(library(GGally)); set.seed(1)
p <- ggpairs(iris[,1:3]); png("a.png"); print(p); dev.off(); stopifnot(file.size("a.png")>1000)
cat("OK\n")
