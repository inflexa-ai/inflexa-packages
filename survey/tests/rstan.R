suppressPackageStartupMessages(library(rstan)); set.seed(1)
options(mc.cores=1); m <- stan_model(model_code="parameters{real y;} model{y~normal(3,1);}"); f <- sampling(m,chains=1,iter=2000,refresh=0,seed=1); stopifnot(abs(mean(extract(f)$y)-3)<.3)
cat("OK\n")
