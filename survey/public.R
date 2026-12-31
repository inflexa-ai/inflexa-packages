# public.R <run.tsv> <out.json>: the public check of the examples of each R package of the list. One download
# from CRAN and one from Bioconductor, and one page for each package of Bioconductor whose check has an error.
arguments <- commandArgs(TRUE)
list <- read.delim(arguments[1], header = FALSE, quote = "", comment.char = "")
folder <- tempfile()
dir.create(folder)
options(timeout = 300, HTTPUserAgent = "generic-client")
get <- function(url) {
  file <- file.path(folder, basename(url))
  if (tryCatch(utils::download.file(url, file, quiet = TRUE, mode = "wb"), error = function(e) 1L) == 0L) file else NULL
}
today <- format(Sys.Date())
quoted <- function(x) if (is.null(x) || is.na(x)) "null" else encodeString(enc2utf8(x), quote = '"', justify = "none")
failed_page <- function(text) {
  found <- regmatches(text, regexpr("### Name: *[^\n]+", text))
  if (length(found)) sub("^### Name: *", "", trimws(found)) else NA
}
rows <- character()
add <- function(package, source, version, examples, page) {
  rows <<- c(rows, sprintf("%s: {\"source\": \"%s\", \"version\": %s, \"date\": \"%s\", \"examples\": \"%s\", \"failed_page\": %s}",
                           quoted(package), source, quoted(version), today, examples, quoted(page)))
}
flavors <- c("r-release-linux-x86_64", "r-patched-linux-x86_64")
results <- readRDS(get("https://cran.r-project.org/web/checks/check_results.rds"))
details <- readRDS(get("https://cran.r-project.org/web/checks/check_details.rds"))
stopifnot(all(flavors %in% results$Flavor))
results <- results[results$Flavor == flavors[1], ]
details <- details[details$Flavor == flavors[1] & grepl("^examples", details$Check) & details$Status %in% c("ERROR", "FAIL"), ]
for (package in unique(list$V3[list$V2 == "--cran"])) {
  row <- results[results$Package == package, ]
  if (nrow(row) == 0) next
  bad <- details[details$Package == package, ]
  # A check that stops at the install says nothing about the examples.
  state <- if (nrow(bad)) "error" else if (row$Status[1] %in% c("ERROR", "FAIL") && is.na(row$T_check[1])) "not known" else "ok"
  add(package, "CRAN", row$Version[1], state, if (nrow(bad)) failed_page(bad$Output[1]) else NA)
}
at <- "https://bioconductor.org/checkResults/3.24/bioc-LATEST/"
status <- strsplit(readLines(get(paste0(at, "BUILD_STATUS_DB.txt"))), "[#:]")
status <- do.call(rbind, lapply(status, function(x) trimws(x[c(1, 3, 4)])))
versions <- read.dcf(get("https://bioconductor.org/packages/3.24/bioc/VIEWS"), fields = c("Package", "Version"))
for (package in unique(list$V3[list$V2 == "--bioc"])) {
  check <- status[status[, 1] == package & status[, 2] == "checksrc", 3]
  if (length(check) == 0) next
  page <- NA
  state <- if (check[1] %in% c("OK", "WARNINGS")) "ok" else "not known"
  if (check[1] == "ERROR") {
    file <- get(paste0(at, package, "/nebbiolo2-checksrc.html"))
    text <- if (is.null(file)) "" else paste(readLines(file, warn = FALSE), collapse = "\n")
    text <- gsub("&#39;", "'", gsub("&gt;", ">", gsub("<[^>]*>", "", text)))
    # The check goes on to the tests after good examples.
    if (grepl("checking examples \\.\\.\\.[^\n]*ERROR", text)) { state <- "error"; page <- failed_page(text) }
    else if (grepl("checking examples \\.\\.\\.[^\n]* OK", text)) state <- "ok"
    Sys.sleep(1)
  }
  add(package, "Bioconductor 3.24", unname(versions[match(package, versions[, "Package"]), "Version"]), state, page)
}
writeLines(c("{", paste(rows, collapse = ",\n"), "}"), arguments[2])
