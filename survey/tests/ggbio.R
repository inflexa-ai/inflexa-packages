suppressPackageStartupMessages(library(ggbio)); set.seed(1)
library(GenomicRanges); g <- GRanges("chr1",IRanges(c(1,20,50),width=15)); p <- autoplot(g); png("a.png"); print(p); dev.off(); stopifnot(file.size("a.png")>1000)
r <- tryCatch({ggbio::ggsave("b.png",p,width=4,height=3); "ggsave works"},error=function(e) paste("ggsave:",conditionMessage(e))); cat("NOTE",r,"\n")
cat("OK\n")
