suppressPackageStartupMessages(library(alakazam)); set.seed(1)
data(ExampleDb); c <- countGenes(ExampleDb,gene="v_call",groups="sample_id",mode="family"); stopifnot(nrow(c)>3); a <- alphaDiversity(ExampleDb,group="sample_id",nboot=20,min_q=0,max_q=2,step_q=1); stopifnot(nrow(a@diversity)>0)
cat("OK\n")
