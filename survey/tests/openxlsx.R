suppressPackageStartupMessages(library(openxlsx)); set.seed(1)
write.xlsx(iris,"a.xlsx"); d <- read.xlsx("a.xlsx"); stopifnot(all.equal(d$Sepal.Length, iris$Sepal.Length))
cat("OK\n")
