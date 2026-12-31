suppressPackageStartupMessages(library(randomForest)); set.seed(1)
m <- randomForest(Species~.,iris,ntree=100); stopifnot(mean(m$predicted==iris$Species)>.9)
cat("OK\n")
