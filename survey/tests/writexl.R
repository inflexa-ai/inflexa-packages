suppressPackageStartupMessages(library(writexl)); set.seed(1)
f <- write_xlsx(iris,"a.xlsx"); d <- readxl::read_excel(f); stopifnot(all.equal(d$Sepal.Length, iris$Sepal.Length))
cat("OK\n")
