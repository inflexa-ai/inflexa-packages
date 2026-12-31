suppressPackageStartupMessages(library(bidask)); set.seed(1)
x <- as.data.frame(sim(n=2000,spread=.01)); s <- edge(x[[1]],x[[2]],x[[3]],x[[4]]); print(s); stopifnot(abs(s-.01)<.003)
cat("OK\n")
