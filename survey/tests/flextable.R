suppressPackageStartupMessages(library(flextable)); set.seed(1)
f <- autofit(flextable(head(iris))); save_as_docx(f,path="a.docx"); stopifnot(file.size("a.docx")>5000)
cat("OK\n")
