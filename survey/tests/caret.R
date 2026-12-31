suppressPackageStartupMessages(library(caret)); set.seed(1)
m <- train(Species~.,iris,method="knn",trControl=trainControl("cv",number=3)); stopifnot(max(m$results$Accuracy)>.9)
cat("OK\n")
