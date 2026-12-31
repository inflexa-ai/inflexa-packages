suppressPackageStartupMessages(library(ROCR)); set.seed(1)
data(ROCR.simple); p <- prediction(ROCR.simple$predictions,ROCR.simple$labels); stopifnot(abs(performance(p,"auc")@y.values[[1]]-.8341875)<1e-6)
cat("OK\n")
