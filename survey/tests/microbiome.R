suppressPackageStartupMessages(library(microbiome)); set.seed(1)
data(dietswap); a <- alpha(dietswap,index="shannon"); x <- transform(dietswap,"compositional"); stopifnot(nrow(a)==222,abs(sum(abundances(x)[,1])-1)<1e-9)
cat("OK\n")
