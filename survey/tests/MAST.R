suppressPackageStartupMessages(library(MAST)); set.seed(1)
m <- log2(matrix(rpois(50*100,1),50,dimnames=list(paste0("g",1:50),paste0("c",1:100)))+1); m[1:5,51:100] <- m[1:5,51:100]+3; s <- FromMatrix(m,data.frame(wellKey=colnames(m),g=rep(c("a","b"),each=50)),data.frame(primerid=rownames(m))); z <- zlm(~g,s); w <- lrTest(z,"g"); stopifnot(all(w[1:5,"hurdle","Pr(>Chisq)"]<1e-6))
cat("OK\n")
