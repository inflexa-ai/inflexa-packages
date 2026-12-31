suppressPackageStartupMessages(library(mice)); set.seed(1)
i <- mice(nhanes,m=2,printFlag=FALSE,seed=1); stopifnot(!anyNA(complete(i))); p <- pool(with(i,lm(bmi~age))); stopifnot(nrow(p$pooled)==2)
cat("OK\n")
