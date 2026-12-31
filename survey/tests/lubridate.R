library(lubridate); stopifnot(ymd("2024-01-31") %m+% months(1) == as.Date("2024-02-29"), wday(ymd("2024-02-29"), week_start=1)==4); cat("OK\n")
