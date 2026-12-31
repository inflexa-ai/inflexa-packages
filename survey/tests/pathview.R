suppressPackageStartupMessages(library(pathview)); set.seed(1)
data(gse16873.d); data(demo.paths); d <- system.file("extdata",package="pathview"); file.copy(list.files(d,"hsa04110",full.names=TRUE),"."); p <- pathview(gse16873.d[,1],pathway.id="04110",species="hsa",out.suffix="t",kegg.native=TRUE,kegg.dir="."); stopifnot(file.exists("hsa04110.t.png"))
cat("OK\n")
