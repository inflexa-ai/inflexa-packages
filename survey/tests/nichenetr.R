suppressPackageStartupMessages(library(nichenetr)); set.seed(1); g <- paste0("G",1:200); m <- matrix(runif(200*3)*.01,200,dimnames=list(g,c("L1","L2","L3"))); m[1:20,"L2"] <- 1
r <- predict_ligand_activities(geneset=g[1:20], background_expressed_genes=g, ligand_target_matrix=m, potential_ligands=c("L1","L2","L3"))
r <- as.data.frame(r); stopifnot(r$test_ligand[which.max(r$pearson)]=="L2", convert_human_to_mouse_symbols("TP53")=="Trp53"); cat("OK\n")
