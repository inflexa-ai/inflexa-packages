suppressPackageStartupMessages(library(ggVennDiagram)); set.seed(1)
p <- ggVennDiagram(list(A=1:10,B=5:15,C=8:20)); ggplot2::ggsave("a.png",p,width=4,height=4); stopifnot(file.size("a.png")>1000)
cat("OK\n")
