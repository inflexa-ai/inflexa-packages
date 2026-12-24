delayedAssign("page", list(name = "widgets", src = c(file = asset())))
delayedAssign("parser", local({
  parser <- new.env(parent = emptyenv())
  parser$python <- file.path(dirname(asset()), "bin", "python3")
  parser
}))
title <- function() "a function with its source"
