# Write the names of `packages` whose functions name a cache folder and a download into the file `found`.
cache <- c("R_user_dir", "user_cache_dir", "BiocFileCache")
network <- c(
  "download.file", "curl_download", "curl_fetch_disk", "multi_download", "write_disk", "GET",
  "req_perform", "bfcadd", "bfcrpath"
)
seen <- utils::hashtab("identical")
values <- function(env) {
  lapply(ls(env, all.names = TRUE, sorted = FALSE), function(name) {
    if (!bindingIsActive(name, env)) tryCatch(get(name, env, inherits = FALSE), error = function(e) NULL)
  })
}
names_in_all <- function(parts) unique(unlist(lapply(parts, names_in), use.names = FALSE))
# The names in each function, also in the methods of S4, R5, and R6.
names_in <- function(x) {
  if (is.function(x)) {
    return(all.names(as.call(c(quote(f), formals(x), body(x)))))
  }
  if (is.environment(x)) {
    # An attached package has the attribute `name`.
    is_of_r <- isNamespace(x) || !is.null(attr(x, "name")) || identical(x, globalenv()) || identical(x, baseenv())
    if (is_of_r || utils::gethash(seen, x, FALSE)) {
      return(NULL)
    }
    utils::sethash(seen, x, TRUE)
    return(names_in_all(values(x)))
  }
  if (isS4(x)) {
    return(names_in_all(attributes(x)))
  }
  if (is.list(x) && !is.data.frame(x)) names_in_all(unclass(x))
}
gets_data <- function(package) {
  found <- names_in_all(values(asNamespace(package)))
  any(cache %in% found) && any(network %in% found)
}
writeLines(as.character(Filter(gets_data, packages)), "found")
