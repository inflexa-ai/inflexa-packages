suppressPackageStartupMessages(library(geneplotter)); set.seed(1)
png("a.png"); smoothScatter(rnorm(1000),rnorm(1000)); multidensity(list(a=rnorm(100),b=rnorm(100))); dev.off(); stopifnot(file.size("a.png")>1000)
cat("OK\n")
