suppressPackageStartupMessages(library(Rsubread)); set.seed(1)
s <- paste(sample(c("A","C","G","T"),5000,TRUE),collapse=""); f <- seq(1,5000,60); writeLines(c(">c1",substring(s,f,pmin(f+59,5000))),"r.fa"); buildindex("i","r.fa",memory=1000); st <- sample(1:4900,200); w <- substring(s,st,st+74); writeLines(as.vector(rbind(paste0("@r",1:200),w,"+",strrep("I",75))),"r.fq"); a <- align("i","r.fq",output_file="o.bam",nthreads=1); stopifnot(a["Mapped_reads",1]>=190)
cat("OK\n")
