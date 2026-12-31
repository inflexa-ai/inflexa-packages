dir.create("~/stringdb", FALSE)
s <- STRINGdb::STRINGdb$new(version = "12.0", species = 9606, score_threshold = 400, input_directory = path.expand("~/stringdb"))
s$load_all()
s$map(data.frame(gene = "TP53"), "gene")
