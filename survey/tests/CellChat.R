suppressPackageStartupMessages(library(CellChat)); set.seed(1); db <- CellChatDB.human; it <- subsetDB(db, search="Secreted Signaling")
g <- unique(c("TGFB1","TGFBR1","TGFBR2","CXCL12","CXCR4","IL6","IL6R","IL6ST", head(rownames(db$geneInfo),0), paste0("X",1:50)))
m <- matrix(rexp(length(g)*120),length(g),dimnames=list(g,paste0("c",1:120))); m["CXCL12",61:120] <- 0; m["CXCR4",1:60] <- 0; m["CXCL12",1:60] <- 5; m["CXCR4",61:120] <- 5
cc <- createCellChat(m, meta=data.frame(l=rep(c("A","B"),each=60),row.names=colnames(m)), group.by="l"); cc@DB <- it
cc <- subsetData(cc); future::plan("sequential"); cc <- identifyOverExpressedGenes(cc, do.fast=FALSE); cc <- identifyOverExpressedInteractions(cc); cc <- computeCommunProb(cc, type="triMean")
d <- subsetCommunication(cc); print(head(d)); stopifnot(any(d$ligand=="CXCL12" & d$source=="A" & d$target=="B")); cat("OK\n")
