library(sf); nc <- st_read(system.file("shape/nc.shp", package="sf"), quiet=TRUE)
p <- st_transform(nc, 32119); a <- as.numeric(sum(st_area(p)))/1e9; stopifnot(nrow(nc)==100, a>120, a<135, nrow(st_intersection(st_geometry(p)[1:2] |> st_sf(), p[1,]))>=1); cat("OK\n")
