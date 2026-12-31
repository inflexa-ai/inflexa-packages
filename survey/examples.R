# examples.R <namespace> <folder>: the scripts of the help pages, `index.tsv` with file, page, and part, and
# what the harness must know about the package. The parts:
#   plain     what the daily check of CRAN and Bioconductor runs
#   donttest  the page with its \donttest code too. The heavy call of a person is often there
#   dontrun   the page with its \dontrun code too. It can need a file or an account
arguments <- commandArgs(TRUE)
package <- arguments[1]
folder <- arguments[2]
library(package, character.only = TRUE)
pages <- tools::Rd_db(package)
code_of <- function(page, donttest, dontrun) {
  file <- tempfile()
  try(tools::Rd2ex(page, file, commentDontrun = !dontrun, commentDonttest = !donttest), silent = TRUE)
  if (file.exists(file)) readLines(file, warn = FALSE, encoding = "UTF-8") else character()
}
parsed <- function(lines) tryCatch(as.list(parse(text = lines, keep.source = FALSE, encoding = "UTF-8")), error = function(e) lines)
index <- character()
for (i in seq_along(pages)) {
  before <- list()
  for (part in c("plain", "donttest", "dontrun")) {
    lines <- code_of(pages[[i]], part != "plain", part == "dontrun")
    code <- parsed(lines)
    if (length(code) == 0 || identical(code, before)) next
    before <- code
    file <- sprintf("%04d-%s.R", i, part)
    writeLines(c("options(warn = 1)", sprintf("library(\"%s\")", package), "set.seed(1)", lines), file.path(folder, file), useBytes = TRUE)
    index <- c(index, paste(file, sub("\\.Rd$", "", basename(names(pages)[i])), part, sep = "\t"))
  }
}
writeLines(index, file.path(folder, "index.tsv"))
fields <- c("Version", "Depends", "Imports", "Suggests", "Enhances", "LinkingTo")
d <- packageDescription(package)
writeLines(c(paste(fields, vapply(fields, function(name) if (is.null(d[[name]])) "" else gsub("\\s+", " ", d[[name]]), ""), sep = "\t"),
             paste("pages", length(pages), sep = "\t")), file.path(folder, "description.tsv"))

# Each function of another package that this one calls, with the names of its arguments. When a run shows that a
# function or an argument is gone, the report finds with this each package that has the call and no example of it.
space <- asNamespace(package)
found <- new.env(hash = TRUE)
owner_of <- function(head) {
  if (is.call(head) && as.character(head[[1]])[1] %in% c("::", ":::") && length(head) == 3L) {
    at <- as.character(head[[2]])
    name <- as.character(head[[3]])
    f <- tryCatch(get(name, envir = asNamespace(at)), error = function(e) NULL)
    if (is.null(f)) return(paste0(at, "::", name, " (absent)"))
  } else if (is.name(head)) {
    name <- as.character(head)
    f <- get0(name, envir = space, mode = "function")
  } else return(NULL)
  e <- if (is.function(f) && !is.primitive(f)) topenv(environment(f))
  if (is.null(e) || !isNamespace(e) || identical(e, space)) return(NULL)
  paste0(getNamespaceName(e), "::", name)
}
walk <- function(code) {
  if (is.call(code)) {
    of <- owner_of(code[[1]])
    if (!is.null(of) && !startsWith(of, "base::")) found[[of]] <- union(found[[of]], c("", setdiff(names(code), "")))
  }
  if (is.recursive(code) && !is.environment(code) && !is.function(code)) for (i in seq_along(code)) {
    part <- tryCatch(code[[i]], error = function(e) NULL)
    if (!missing(part) && !is.null(part)) walk(part)
  }
}
functions_of <- function(f) {
  if (is.function(f) && !is.primitive(f)) list(f)
  else if (inherits(f, "refObjectGenerator")) as.list(f$def@refMethods)
  else if (inherits(f, "R6ClassGenerator")) c(f$public_methods, f$private_methods)
  else list()
}
objects <- lapply(ls(space, all.names = TRUE), function(name) tryCatch(functions_of(get(name, envir = space)), error = function(e) list()))
tables <- lapply(ls(space, all.names = TRUE, pattern = "^\\.__T__"), function(name) tryCatch(as.list(space[[name]]), error = function(e) list()))
for (f in c(unlist(objects, recursive = FALSE), unlist(tables, recursive = FALSE))) {
  if (is.function(f) && !is.primitive(f)) tryCatch(walk(body(f)), error = function(e) NULL)
}
names <- sort(ls(found, all.names = TRUE))
writeLines(vapply(names, function(name) paste(name, paste(setdiff(found[[name]], ""), collapse = ","), sep = "\t"), ""), file.path(folder, "calls.tsv"))
