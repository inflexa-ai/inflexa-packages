suppressPackageStartupMessages(library(scop)); set.seed(1)
data(pancreas_sub); s <- pancreas_sub; p <- CellStatPlot(s,stat.by="Phase",group.by="CellType"); ggplot2::ggsave("a.png",p,width=6,height=5); stopifnot(file.size("a.png")>1000)
cat("OK\n")
