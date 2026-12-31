suppressPackageStartupMessages(library(msa)); set.seed(1)
x <- msa(readAAStringSet(system.file("examples","exampleAA.fasta",package="msa")),"ClustalW"); y <- msa(readAAStringSet(system.file("examples","exampleAA.fasta",package="msa")),"Muscle"); stopifnot(nrow(x)==nrow(y),ncol(x)>400)
cat("OK\n")
