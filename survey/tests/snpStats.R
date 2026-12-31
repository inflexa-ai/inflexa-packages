suppressPackageStartupMessages(library(snpStats)); set.seed(1)
data(for.exercise); s <- col.summary(snps.10); t <- single.snp.tests(cc,data=subject.support,snp.data=snps.10); stopifnot(nrow(s)==ncol(snps.10),length(p.value(t,1))==ncol(snps.10))
cat("OK\n")
