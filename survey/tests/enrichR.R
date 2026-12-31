suppressPackageStartupMessages(library(enrichR)); set.seed(1)
f <- data.frame(Term=c("a","b"),Overlap=c("2/10","3/20"),P.value=c(.01,.02),Adjusted.P.value=c(.01,.02),Old.P.value=0,Old.Adjusted.P.value=0,Odds.Ratio=2:3,Combined.Score=5:6,Genes=c("X;Y","X;Y;Z")); p <- plotEnrich(f,showTerms=2); ggplot2::ggsave("a.png",p,width=4,height=3); stopifnot(file.size("a.png")>1000)
cat("OK\n")
