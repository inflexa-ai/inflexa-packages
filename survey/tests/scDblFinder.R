suppressPackageStartupMessages(library(scDblFinder)); set.seed(1)
sce <- mockDoubletSCE(ncells=c(150,200,180),ngenes=300); sce <- suppressWarnings(scDblFinder(sce,verbose=FALSE)); stopifnot(all(c("singlet","doublet")%in%levels(sce$scDblFinder.class)),!anyNA(sce$scDblFinder.score))
cat("OK\n")
