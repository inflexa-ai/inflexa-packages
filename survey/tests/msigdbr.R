suppressPackageStartupMessages(library(msigdbr)); set.seed(1)
d <- msigdbr(species="Homo sapiens",collection="H"); stopifnot(length(unique(d$gs_name))==50)
cat("OK\n")
