suppressPackageStartupMessages(library(lavaan)); set.seed(1)
f <- cfa("v=~x1+x2+x3\nt=~x4+x5+x6\ns=~x7+x8+x9",HolzingerSwineford1939); stopifnot(abs(fitMeasures(f,"chisq")-85.306)<.01)
cat("OK\n")
