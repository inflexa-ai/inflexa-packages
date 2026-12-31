suppressPackageStartupMessages(library(pdftools)); set.seed(1)
pdf("a.pdf"); plot.new(); text(.5,.5,"Hello survey"); dev.off(); stopifnot(grepl("Hello survey",pdf_text("a.pdf")), pdf_info("a.pdf")$pages==1)
cat("OK\n")
