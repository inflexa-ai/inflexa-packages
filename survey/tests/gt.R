suppressPackageStartupMessages(library(gt)); set.seed(1)
h <- as_raw_html(gt(head(mtcars,2))); stopifnot(nchar(h)>500)
cat("OK\n")
