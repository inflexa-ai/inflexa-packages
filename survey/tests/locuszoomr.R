suppressPackageStartupMessages({library(locuszoomr); library(EnsDb.Hsapiens.v86)}); data(SLE_gwas_sub)
l <- locus(SLE_gwas_sub, gene="UBE2L3", flank=1e5, ens_db="EnsDb.Hsapiens.v86"); stopifnot(nrow(l$data)>10, "UBE2L3" %in% l$TX$gene_name)
png("a.png"); locus_plot(l); dev.off(); stopifnot(file.size("a.png")>1000); cat("OK\n")
