suppressPackageStartupMessages(library(ropls)); set.seed(1)
data(sacurine); o <- opls(sacurine$dataMatrix,sacurine$sampleMetadata[,"gender"],fig.pdfC="none",info.txtC="none",predI=2); stopifnot(getSummaryDF(o)[["Q2(cum)"]]>.4)
cat("OK\n")
