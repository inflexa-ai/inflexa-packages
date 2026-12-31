suppressPackageStartupMessages(library(FactoMineR)); set.seed(1)
p <- PCA(iris[,1:4],graph=FALSE); stopifnot(abs(p$eig[1,2]-72.96)<.01)
cat("OK\n")
