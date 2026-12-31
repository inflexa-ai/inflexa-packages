suppressPackageStartupMessages(library(gtsummary)); set.seed(1)
t <- tbl_summary(trial,by=trt,include=c(age,grade)) |> add_p(); d <- as.data.frame(t); stopifnot(nrow(d)>=5, ncol(d)==4)
cat("OK\n")
