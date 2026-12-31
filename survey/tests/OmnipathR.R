suppressPackageStartupMessages(library(OmnipathR)); set.seed(1)
stopifnot(exists("import_omnipath_interactions")||exists("omnipath")); u <- tryCatch(uniprot_full_id_mapping_table,error=function(e) NULL); g <- interaction_graph(data.frame(source="P1",target="P2",source_genesymbol="A",target_genesymbol="B",is_directed=1,is_stimulation=1,is_inhibition=0,sources="x",references="y")); stopifnot(igraph::vcount(g)==2)
cat("OK\n")
