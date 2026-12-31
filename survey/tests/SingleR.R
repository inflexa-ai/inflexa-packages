suppressPackageStartupMessages(library(SingleR)); set.seed(1); g <- paste0("g",1:300)
mk <- function(n,k) { m <- matrix(rpois(300*n,2),300,dimnames=list(g,NULL)); m[(k*50+1):(k*50+50),] <- rpois(50*n,20); log2(m+1) }
ref <- cbind(mk(20,0),mk(20,1),mk(20,2)); lab <- rep(c("A","B","C"),each=20); test <- cbind(mk(10,0),mk(10,1),mk(10,2)); colnames(test) <- paste0("c",1:30)
r <- SingleR(test, ref, lab); stopifnot(mean(r$labels==rep(c("A","B","C"),each=10))==1); cat("OK\n")
