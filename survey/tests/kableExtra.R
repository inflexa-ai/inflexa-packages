suppressPackageStartupMessages(library(kableExtra)); set.seed(1)
h <- kbl(head(iris),format="html") |> kable_styling("striped"); stopifnot(grepl("table-striped",h))
cat("OK\n")
