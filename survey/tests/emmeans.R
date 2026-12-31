suppressPackageStartupMessages(library(emmeans)); set.seed(1)
m <- lm(breaks~wool*tension,warpbreaks); e <- as.data.frame(emmeans(m,~tension)); stopifnot(abs(e$emmean[1]-36.38889)<1e-4)
cat("OK\n")
