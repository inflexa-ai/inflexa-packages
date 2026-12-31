suppressPackageStartupMessages(library(brms)); set.seed(1)
s <- make_stancode(count~zAge+(1|patient),epilepsy,poisson()); stopifnot(grepl("poisson_log",s)); f <- brm(mpg~wt,mtcars,chains=1,iter=1000,refresh=0,seed=1); stopifnot(abs(fixef(f)["wt",1]+5.3)<1)
cat("OK\n")
