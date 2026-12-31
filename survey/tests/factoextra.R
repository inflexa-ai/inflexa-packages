suppressPackageStartupMessages(library(factoextra)); set.seed(1)
p <- fviz_pca_ind(prcomp(iris[,1:4])); ggplot2::ggsave("a.png",p,width=4,height=4); stopifnot(file.size("a.png")>1000)
cat("OK\n")
