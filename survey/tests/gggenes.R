suppressPackageStartupMessages(library(gggenes)); set.seed(1)
library(ggplot2); p <- ggplot(example_genes,aes(xmin=start,xmax=end,y=molecule,fill=gene))+geom_gene_arrow(); ggsave("a.png",p,width=5,height=4); stopifnot(file.size("a.png")>1000)
cat("OK\n")
