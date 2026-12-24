page <- list(name = "widgets", src = c(file = asset()))
parser <- new.env(parent = emptyenv())
parser$python <- file.path(dirname(asset()), "bin", "python3")
title <- function() "a function with its source"
