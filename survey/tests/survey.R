suppressPackageStartupMessages(library(survey)); set.seed(1)
data(api); d <- svydesign(id=~dnum,weights=~pw,data=apiclus1,fpc=~fpc); stopifnot(abs(coef(svymean(~api00,d))-644.17)<.01)
cat("OK\n")
