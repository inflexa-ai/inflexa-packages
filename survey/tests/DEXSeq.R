suppressPackageStartupMessages(library(DEXSeq)); set.seed(1)
k <- matrix(rnbinom(100*6,mu=200,size=20),100); k[1,4:6] <- k[1,4:6]*6L; storage.mode(k) <- "integer"; d <- DEXSeqDataSet(k,data.frame(condition=factor(rep(c("a","b"),each=3))),~sample+exon+condition:exon,rep(paste0("E",1:10),10),rep(paste0("g",1:10),each=10)); d <- estimateSizeFactors(d); d <- estimateDispersions(d,fitType="mean",quiet=TRUE); d <- testForDEU(d); r <- DEXSeqResults(d); stopifnot(which.min(r$pvalue)==1)
cat("OK\n")
