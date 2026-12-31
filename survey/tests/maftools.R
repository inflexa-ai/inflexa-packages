suppressPackageStartupMessages(library(maftools)); set.seed(1)
l <- read.maf(system.file("extdata","tcga_laml.maf.gz",package="maftools"),verbose=FALSE); stopifnot(getGeneSummary(l)$Hugo_Symbol[1]=="FLT3"); png("a.png"); oncoplot(l,top=5); dev.off()
cat("OK\n")
