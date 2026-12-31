suppressPackageStartupMessages(library(ArchR)); set.seed(1)
p <- ggPoint(x=1:10,y=1:10); stopifnot(inherits(p,"ggplot"))
options(scipen=100); addArchRThreads(1); data(geneAnnoHg19); data(genomeAnnoHg19); ga <- genomeAnnoHg19; cs <- ga$chromSizes; ga$chromSizes <- cs[as.character(GenomicRanges::seqnames(cs)) %in% c("chr1","chr2")]; ga$genome <- "nullGenome"
ts <- geneAnnoHg19$TSS; ts <- ts[as.character(GenomicRanges::seqnames(ts)) %in% c("chr1","chr2")]; n <- 60*2000; i <- sample(length(ts),n,TRUE); st <- pmax(1000,GenomicRanges::start(ts)[i]+round(rnorm(n,sd=300))); d <- data.frame(c=as.character(GenomicRanges::seqnames(ts))[i],s=st,e=st+sample(40:400,n,TRUE),b=paste0("cell",rep(1:60,2000)),k=1L); d <- d[order(d$c,d$s),]
write.table(d,"f.tsv",sep="\t",quote=FALSE,row.names=FALSE,col.names=FALSE); z <- Rsamtools::bgzip("f.tsv","f.tsv.gz"); Rsamtools::indexTabix(z,format="bed")
a <- createArrowFiles(c(s="f.tsv.gz"),geneAnnotation=geneAnnoHg19,genomeAnnotation=ga,minTSS=0,minFrags=500,threads=1); if (!length(a)) for (l in list.files("ArchRLogs",full.names=TRUE)) writeLines(tail(readLines(l),60)); stopifnot(identical(unname(a),"s.arrow")); m <- getMatrixFromArrow("s.arrow","GeneScoreMatrix"); print(dim(m)); stopifnot(ncol(m)==60,nrow(m)>1000)
cat("OK\n")
