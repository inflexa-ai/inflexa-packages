suppressPackageStartupMessages(library(i4results))
r <- i4results(lm(mpg~wt,mtcars),list(hp=lm(mpg~wt+hp,mtcars))); print(r); stopifnot(nrow(r)==1,r$o_coeff==-5.344,r$r_coeff==-3.878)
cat("OK\n")
