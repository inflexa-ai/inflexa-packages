# In front of each script of R: writes the facts of the error that ends it into ${SURVEY_FACTS}. A global
# calling handler sees only an error that nothing in the script catches, and it changes no result.
globalCallingHandlers(error = local({
  one <- function(x) encodeString(paste(as.character(x), collapse = " "), quote = '"', na.encode = FALSE)
  package_of <- function(f) {
    e <- if (is.function(f)) environment(f)
    e <- if (is.null(e)) baseenv() else topenv(e)
    if (identical(e, baseenv())) "base" else if (isNamespace(e)) getNamespaceName(e)[[1]] else ""
  }
  name_of <- function(call) {
    head <- if (is.call(call)) call[[1]]
    if (is.name(head) || is.call(head) && as.character(head[[1]])[1] %in% c("::", ":::", "$", "@")) paste(deparse(head), collapse = "") else "<function>"
  }
  recorder <- function(e) {
    try(silent = TRUE, {
      out <- file(Sys.getenv("SURVEY_FACTS"), "w")
      on.exit(close(out))
      root <- e
      while (inherits(root$parent, "condition")) root <- root$parent
      call <- conditionCall(root)
      lines <- c(paste0("message\t", one(conditionMessage(e))), paste0("root\t", one(conditionMessage(root))),
                 paste0("classes\t", one(class(root))), paste0("call\t", one(if (!is.null(call)) deparse(call, nlines = 1L))))
      for (i in seq_len(sys.nframe())) {
        f <- sys.function(i)
        if (identical(f, recorder)) break
        package <- package_of(f)
        version <- if (nzchar(package)) try(as.character(getNamespaceVersion(package)), silent = TRUE) else ""
        name <- sub("^.*:::?", "", name_of(sys.call(i)))
        lines <- c(lines, paste("frame", one(package), one(if (inherits(version, "try-error")) "" else version), one(name), sep = "\t"))
      }
      # The function of an unused argument has no frame, because its call did not start.
      if (is.call(call)) {
        for (i in rev(seq_len(sys.nframe()))) {
          f <- try(eval(call[[1]], sys.frame(i)), silent = TRUE)
          if (is.function(f)) {
            lines <- c(lines, paste0("call_package\t", one(package_of(f))))
            break
          }
        }
      }
      writeLines(lines, out)
    })
  }
  recorder
}))
