suppressPackageStartupMessages(library(tidyverse)); set.seed(1)
r <- as_tibble(iris) |> group_by(Species) |> summarise(m=mean(Sepal.Length)) |> pivot_wider(names_from=Species, values_from=m); stopifnot(abs(r$setosa-5.006)<1e-9); d <- read_csv(I("a,b\n1,x\n"), show_col_types=FALSE); stopifnot(d$b=="x")
cat("OK\n")
