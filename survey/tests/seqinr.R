suppressPackageStartupMessages(library(seqinr)); set.seed(1)
s <- s2c("ATGGCCTAA"); stopifnot(c2s(translate(s))=="MA*", abs(GC(s)-4/9)<1e-9); x <- read.fasta(system.file("sequences/ct.fasta.gz",package="seqinr")); stopifnot(length(x)>=1)
cat("OK\n")
