suppressPackageStartupMessages(library(ChIPseeker)); set.seed(1)
library(TxDb.Hsapiens.UCSC.hg19.knownGene); f <- getSampleFiles()[[4]]; p <- readPeakFile(f); a <- annotatePeak(p[1:200],TxDb=TxDb.Hsapiens.UCSC.hg19.knownGene,tssRegion=c(-3000,3000),verbose=FALSE); stopifnot(nrow(as.data.frame(a))>150)
cat("OK\n")
