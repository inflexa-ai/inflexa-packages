suppressPackageStartupMessages(library(rliger)); set.seed(1)
data(pbmc); l <- normalize(pbmc)|>selectGenes()|>scaleNotCenter()|>runIntegration(k=5,nIteration=5,verbose=FALSE); l <- alignFactors(l); stopifnot(ncol(getMatrix(l,"H.norm"))==5)
cat("OK\n")
