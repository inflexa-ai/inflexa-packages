suppressPackageStartupMessages(library(janitor)); set.seed(1)
d <- clean_names(data.frame(`My Var`=1,`x%`=2,check.names=FALSE)); stopifnot(identical(names(d),c("my_var","x_percent"))); t <- tabyl(mtcars,cyl); stopifnot(t$n==c(11,7,14))
cat("OK\n")
