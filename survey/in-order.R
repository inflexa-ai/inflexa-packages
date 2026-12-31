# in-order.R <folder>: the plain examples in the order of the public check, in one process, as `R CMD check`
# runs them. It goes on after an error, and writes page, result, and message into ${SURVEY_FACTS}.
# The public check has one plot device for all examples, and it takes away what an example attached.
# An example can write each name of the global environment, thus the state of the loop is in a function.
(function(folder, out) {
  index <- read.delim(file.path(folder, "index.tsv"), header = FALSE, quote = "", col.names = c("file", "page", "part"))
  index <- index[index$part == "plain", ]
  grDevices::pdf("examples.pdf", encoding = "ISOLatin1")
  par <- graphics::par(no.readonly = TRUE)
  attached <- search()
  at <- getwd()
  for (i in seq_len(nrow(index))) {
    message <- tryCatch({
      base::source(file.path(folder, index$file[i]), local = globalenv(), print.eval = TRUE, encoding = "UTF-8")
      NULL
    }, error = function(e) encodeString(conditionMessage(e)))
    result <- if (is.null(message)) c("ok", "") else c("fail", message)
    base::cat(paste(c(index$page[i], result), collapse = "\t"), "\n", sep = "", file = out, append = TRUE)
    if (grDevices::dev.cur() > 1L) try(graphics::par(par), silent = TRUE)
    for (item in setdiff(search(), attached)) try(detach(item, character.only = TRUE), silent = TRUE)
    setwd(at)
    rm(list = ls(globalenv(), all.names = TRUE), envir = globalenv())
    RNGkind("default")
  }
})(commandArgs(TRUE)[1], Sys.getenv("SURVEY_FACTS"))
