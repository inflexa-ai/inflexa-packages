suppressPackageStartupMessages(library(bio3d)); set.seed(1)
p <- read.pdb(system.file("examples/1hel.pdb",package="bio3d")); m <- nma(p,inds=atom.select(p,"calpha"),mass=FALSE); k <- m$force.constants; print(k[1:8]); stopifnot(length(pdbseq(p))==129, all(abs(k[1:6])<1e-6), k[7]>1e-6)
cat("OK\n")
