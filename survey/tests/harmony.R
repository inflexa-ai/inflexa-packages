library(harmony); set.seed(1); b <- rep(c("a","b"), each=600); ct <- rep(c("x","y","z"), 400); x <- matrix(rnorm(1200*10,sd=.5),1200); x[ct=="y",1] <- x[ct=="y",1]+8; x[ct=="z",2] <- x[ct=="z",2]+8; x[b=="b",3] <- x[b=="b",3]+3
h <- RunHarmony(x, data.frame(b=b), "b", verbose=FALSE); d0 <- abs(diff(tapply(x[,3],b,mean))); d1 <- abs(diff(tapply(h[,3],b,mean))); cat(d0,d1,"\n")
stopifnot(all(dim(h)==c(1200,10)), d1 < d0/2, abs(mean(h[ct=="y",1])-mean(h[ct=="x",1]))>5); cat("OK\n")
