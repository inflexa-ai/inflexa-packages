suppressPackageStartupMessages(library(immunarch)); set.seed(1)
data(immdata); e <- repExplore(immdata$data,"volume"); stopifnot(nrow(e)==length(immdata$data)); d <- repDiversity(immdata$data,"gini"); stopifnot(length(d)>0)
cat("OK\n")
