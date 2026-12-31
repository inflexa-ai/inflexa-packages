suppressPackageStartupMessages(library(schard)); set.seed(1)
m <- matrix(rpois(200,3),20); library(rhdf5); f <- "a.h5ad"; s <- as(m,"dgCMatrix"); h5createFile(f); h5createGroup(f,"X"); h5write(as.numeric(s@x),f,"X/data"); h5write(s@i,f,"X/indices"); h5write(s@p,f,"X/indptr"); fid <- H5Fopen(f); g <- H5Gopen(fid,"X"); h5writeAttribute("csr_matrix",g,"encoding-type"); h5writeAttribute(c(10L,20L),g,"shape"); H5Gclose(g); H5Fclose(fid); x <- h5ad2Matrix(f,"X"); stopifnot(sum(x)==sum(m))
cat("OK\n")
