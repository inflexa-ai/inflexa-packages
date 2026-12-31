suppressPackageStartupMessages(library(STRINGdb)); set.seed(1)
s <- tryCatch(STRINGdb$new(version="12.0",species=9606,score_threshold=400,input_directory=path.expand("~/stringdb")),error=function(e) conditionMessage(e)); print(s); stopifnot(is.character(s)||is(s,"STRINGdb")); stopifnot(existsMethod<-is.function(STRINGdb$methods))
cat("OK\n")
