suppressPackageStartupMessages(library(SNPRelate)); set.seed(1)
f <- snpgdsOpen(snpgdsExampleFileName()); p <- snpgdsPCA(f,num.thread=1,verbose=FALSE); stopifnot(length(p$sample.id)==279,p$varprop[1]>.1)
cat("OK\n")
